use crate::ast::{
    Access, BinOp, Block, CallArg, ClassMember, Decl, Else, Expr, FnBody, FnDecl,
    IfCond, ImportSource, InterpPart, MarkupChild, Module, Param, Spanned, Stmt, SwitchExprBody,
    Type, UnOp,
};
use diagnostics::{Code, Diagnostic, Span};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex};

// Large standard-library modules (the UI core is over a mebibyte) need more
// than the original 500k. The cap is a safety net, not a size limit. The
// selfhosted cli driver graph (87 files, thousands of exported roots) needs
// billions of aggregate burns even with memo replay charged at replay cost;
// 128M per file is the measured headroom for that graph.
pub const DEFAULT_FUEL: u64 = 128_000_000;
const SNIPPET_MAX: usize = 80;
const SIG_MAX: usize = 96;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CapabilityTier {
    Pure,
    Delegated,
    Ambient,
    Hazard,
}

impl fmt::Display for CapabilityTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            CapabilityTier::Pure => "pure",
            CapabilityTier::Delegated => "delegated",
            CapabilityTier::Ambient => "ambient",
            CapabilityTier::Hazard => "hazard",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Capability {
    Clock,
    Random,
    FsRead(String),
    FsWrite(String),
    FsDelegated,
    NetHttp(String),
    NetWs(String),
    NetConnect(String),
    NetListen(String),
    NetResolve,
    NetDelegated,
    EnvRead(String),
    ProcessSpawn(String),
    TermWrite,
    TermRead,
    TermRaw,
    Cffi(String),
    RawPointers,
    NativeHost,
}

fn host_part(scope: &str) -> &str {
    split_host_port(scope).0
}

fn split_host_port(scope: &str) -> (&str, Option<&str>) {
    if let Some(rest) = scope.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let after = &rest[end + 1..];
            if let Some(port) = after.strip_prefix(':') {
                return (&scope[..end + 2], Some(port));
            }
            return (&scope[..end + 2], None);
        }
        return (scope, None);
    }
    match scope.rsplit_once(':') {
        Some((host, port))
            if port == "*"
                || port.bytes().all(|b| b.is_ascii_digit())
                || port
                    .split_once('-')
                    .is_some_and(|(lo, hi)| {
                        !lo.is_empty()
                            && !hi.is_empty()
                            && lo.bytes().all(|b| b.is_ascii_digit())
                            && hi.bytes().all(|b| b.is_ascii_digit())
                    }) =>
        {
            (host, Some(port))
        }
        _ => (scope, None),
    }
}

fn is_wildcard_host(host: &str) -> bool {
    host == "*" || host.starts_with("*.")
}

impl Capability {
    pub fn tier(&self) -> CapabilityTier {
        match self {
            Capability::FsDelegated | Capability::NetDelegated => CapabilityTier::Delegated,
            Capability::Cffi(_) | Capability::RawPointers | Capability::NativeHost => {
                CapabilityTier::Hazard
            }
            Capability::FsRead(s) | Capability::FsWrite(s) => {
                if s == "*" {
                    CapabilityTier::Hazard
                } else {
                    CapabilityTier::Ambient
                }
            }
            Capability::NetHttp(s) | Capability::NetWs(s) => {
                if s == "*" {
                    CapabilityTier::Hazard
                } else {
                    CapabilityTier::Ambient
                }
            }
            Capability::NetConnect(s) => {
                if is_wildcard_host(host_part(s)) {
                    CapabilityTier::Hazard
                } else {
                    CapabilityTier::Ambient
                }
            }
            Capability::NetListen(s) => {
                if is_wildcard_host(host_part(s)) {
                    CapabilityTier::Hazard
                } else {
                    CapabilityTier::Ambient
                }
            }
            Capability::ProcessSpawn(s) => {
                if s == "*" {
                    CapabilityTier::Hazard
                } else {
                    CapabilityTier::Ambient
                }
            }
            _ => CapabilityTier::Ambient,
        }
    }

    pub fn is_delegated(&self) -> bool {
        matches!(self, Capability::FsDelegated | Capability::NetDelegated)
    }
}

fn port_covers(grant: Option<&str>, req: Option<&str>) -> bool {
    match grant {
        None | Some("*") => true,
        Some(g) => match req {
            None | Some("*") => false,
            Some(r) => {
                let bounds = |p: &str| -> Option<(u32, u32)> {
                    if let Some((lo, hi)) = p.split_once('-') {
                        Some((lo.parse().ok()?, hi.parse().ok()?))
                    } else {
                        let v: u32 = p.parse().ok()?;
                        Some((v, v))
                    }
                };
                match (bounds(g), bounds(r)) {
                    (Some((glo, ghi)), Some((rlo, rhi))) => glo <= rlo && rhi <= ghi,
                    _ => g == r,
                }
            }
        },
    }
}

fn bytes_eq_ignore_ascii_case(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y))
}

fn host_covers(grant: &str, req: &str) -> bool {
    if grant == "*" {
        return true;
    }
    if let Some(suffix) = grant.strip_prefix("*.") {
        let bytes = req.as_bytes();
        let dot = req.len().checked_sub(suffix.len() + 1);
        return dot.is_some_and(|d| bytes[d] == b'.')
            && req.len() > suffix.len() + 1
            && bytes_eq_ignore_ascii_case(&bytes[req.len() - suffix.len()..], suffix.as_bytes());
    }
    grant.eq_ignore_ascii_case(req)
}

fn host_scope_covers(grant: &str, req: &str) -> bool {
    let (gh, gp) = split_host_port(grant);
    let (rh, rp) = split_host_port(req);
    host_covers(gh, rh) && port_covers(gp, rp)
}

fn name_pattern_covers(grant: &str, req: &str) -> bool {
    if grant == "*" {
        return true;
    }
    if let Some(prefix) = grant.strip_suffix('*') {
        return req.starts_with(prefix);
    }
    grant == req
}

fn fs_scope_covers(grant: &str, req: &str) -> bool {
    if grant == "*" {
        return true;
    }
    if let Some(dir) = grant.strip_suffix("/**") {
        let req_path = req.strip_suffix("/**").unwrap_or(req);
        return req_path == dir
            || (dir.is_empty() && req_path.starts_with('/'))
            || (req_path.len() > dir.len()
                && req_path.starts_with(dir)
                && req_path.as_bytes()[dir.len()] == b'/');
    }
    grant == req
}

fn url_scope_covers(grant: &str, req: &str) -> bool {
    if grant == "*" {
        return true;
    }
    if let Some(prefix) = grant.strip_suffix('*') {
        let trimmed = prefix.trim_end_matches('/');
        let req_bytes = req.as_bytes();
        return (req.len() >= prefix.len()
            && bytes_eq_ignore_ascii_case(&req_bytes[..prefix.len()], prefix.as_bytes()))
            || (req.len() == trimmed.len()
                && bytes_eq_ignore_ascii_case(req_bytes, trimmed.as_bytes()));
    }
    grant.eq_ignore_ascii_case(req)
}

pub fn grant_covers(grant: &Capability, requirement: &Capability) -> bool {
    if grant == requirement {
        return true;
    }
    match (grant, requirement) {
        (Capability::FsRead(g), Capability::FsRead(r)) => fs_scope_covers(g, r),
        (Capability::FsWrite(g), Capability::FsWrite(r)) => fs_scope_covers(g, r),
        (Capability::NetHttp(g), Capability::NetHttp(r)) => url_scope_covers(g, r),
        (Capability::NetWs(g), Capability::NetWs(r)) => url_scope_covers(g, r),
        (Capability::NetConnect(g), Capability::NetConnect(r)) => host_scope_covers(g, r),
        (Capability::NetListen(g), Capability::NetListen(r)) => host_scope_covers(g, r),
        (Capability::EnvRead(g), Capability::EnvRead(r)) => name_pattern_covers(g, r),
        (Capability::ProcessSpawn(g), Capability::ProcessSpawn(r)) => {
            name_pattern_covers(g, r)
        }
        (Capability::Cffi(g), Capability::Cffi(r)) => g == "*" || g == r,
        _ => false,
    }
}

#[derive(Default)]
struct UrlGrants {
    any: bool,
    prefixes: BTreeSet<String>,
    prefix_lens: BTreeSet<usize>,
    trimmed: BTreeSet<String>,
    exact: BTreeSet<String>,
}

impl UrlGrants {
    fn add(&mut self, scope: &str) {
        if scope == "*" {
            self.any = true;
        } else if let Some(prefix) = scope.strip_suffix('*') {
            self.prefix_lens.insert(prefix.len());
            self.prefixes.insert(prefix.to_ascii_lowercase());
            self.trimmed.insert(prefix.trim_end_matches('/').to_ascii_lowercase());
        } else {
            self.exact.insert(scope.to_ascii_lowercase());
        }
    }

    fn covers(&self, req: &str) -> bool {
        if self.any {
            return true;
        }
        for len in &self.prefix_lens {
            if let Some(head) = req.get(..*len)
                && self.prefixes.contains(&head.to_ascii_lowercase())
            {
                return true;
            }
        }
        if self.exact.is_empty() && self.trimmed.is_empty() {
            return false;
        }
        let lower = req.to_ascii_lowercase();
        self.exact.contains(&lower) || self.trimmed.contains(&lower)
    }
}

#[derive(Default)]
struct HostGrants<'a> {
    any_host_ports: Vec<Option<&'a str>>,
    suffix: BTreeMap<String, Vec<Option<&'a str>>>,
    exact: BTreeMap<String, Vec<Option<&'a str>>>,
}

impl<'a> HostGrants<'a> {
    fn add(&mut self, scope: &'a str) {
        let (host, port) = split_host_port(scope);
        if host == "*" {
            self.any_host_ports.push(port);
        } else if let Some(suffix) = host.strip_prefix("*.") {
            self.suffix.entry(suffix.to_ascii_lowercase()).or_default().push(port);
        } else {
            self.exact.entry(host.to_ascii_lowercase()).or_default().push(port);
        }
    }

    fn covers(&self, req: &str) -> bool {
        let (host, port) = split_host_port(req);
        if self.any_host_ports.iter().any(|g| port_covers(*g, port)) {
            return true;
        }
        let host_lower = host.to_ascii_lowercase();
        if self
            .exact
            .get(&host_lower)
            .is_some_and(|ports| ports.iter().any(|g| port_covers(*g, port)))
        {
            return true;
        }
        for (i, b) in host_lower.bytes().enumerate() {
            if b == b'.'
                && i > 0
                && self
                    .suffix
                    .get(&host_lower[i + 1..])
                    .is_some_and(|ports| ports.iter().any(|g| port_covers(*g, port)))
            {
                return true;
            }
        }
        false
    }
}

pub struct GrantIndex<'a> {
    exact: &'a BTreeSet<Capability>,
    fs_read_any: bool,
    fs_read_dirs: BTreeSet<&'a str>,
    fs_write_any: bool,
    fs_write_dirs: BTreeSet<&'a str>,
    env_any: bool,
    env_prefixes: BTreeSet<&'a str>,
    env_prefix_lens: BTreeSet<usize>,
    spawn_any: bool,
    spawn_prefixes: BTreeSet<&'a str>,
    spawn_prefix_lens: BTreeSet<usize>,
    http: UrlGrants,
    ws: UrlGrants,
    connect: HostGrants<'a>,
    listen: HostGrants<'a>,
    cffi_any: bool,
}

fn fs_dir_grant<'a>(scope: &'a str, any: &mut bool, dirs: &mut BTreeSet<&'a str>) {
    if scope == "*" {
        *any = true;
    } else if let Some(dir) = scope.strip_suffix("/**") {
        dirs.insert(dir);
    }
}

fn pattern_grant<'a>(
    scope: &'a str,
    any: &mut bool,
    prefixes: &mut BTreeSet<&'a str>,
    lens: &mut BTreeSet<usize>,
) {
    if scope == "*" {
        *any = true;
    } else if let Some(prefix) = scope.strip_suffix('*') {
        lens.insert(prefix.len());
        prefixes.insert(prefix);
    }
}

fn fs_dirs_cover(dirs: &BTreeSet<&str>, req: &str) -> bool {
    let req_path = req.strip_suffix("/**").unwrap_or(req);
    if dirs.contains(req_path) {
        return true;
    }
    req_path
        .bytes()
        .enumerate()
        .any(|(i, b)| b == b'/' && dirs.contains(&req_path[..i]))
}

impl<'a> GrantIndex<'a> {
    pub fn new(grants: &'a BTreeSet<Capability>) -> GrantIndex<'a> {
        let mut index = GrantIndex {
            exact: grants,
            fs_read_any: false,
            fs_read_dirs: BTreeSet::new(),
            fs_write_any: false,
            fs_write_dirs: BTreeSet::new(),
            env_any: false,
            env_prefixes: BTreeSet::new(),
            env_prefix_lens: BTreeSet::new(),
            spawn_any: false,
            spawn_prefixes: BTreeSet::new(),
            spawn_prefix_lens: BTreeSet::new(),
            http: UrlGrants::default(),
            ws: UrlGrants::default(),
            connect: HostGrants::default(),
            listen: HostGrants::default(),
            cffi_any: false,
        };
        for grant in grants {
            match grant {
                Capability::FsRead(s) => {
                    fs_dir_grant(s, &mut index.fs_read_any, &mut index.fs_read_dirs)
                }
                Capability::FsWrite(s) => {
                    fs_dir_grant(s, &mut index.fs_write_any, &mut index.fs_write_dirs)
                }
                Capability::EnvRead(s) => pattern_grant(
                    s,
                    &mut index.env_any,
                    &mut index.env_prefixes,
                    &mut index.env_prefix_lens,
                ),
                Capability::ProcessSpawn(s) => pattern_grant(
                    s,
                    &mut index.spawn_any,
                    &mut index.spawn_prefixes,
                    &mut index.spawn_prefix_lens,
                ),
                Capability::NetHttp(s) => index.http.add(s),
                Capability::NetWs(s) => index.ws.add(s),
                Capability::NetConnect(s) => index.connect.add(s),
                Capability::NetListen(s) => index.listen.add(s),
                Capability::Cffi(s) if s == "*" => index.cffi_any = true,
                _ => {}
            }
        }
        index
    }

    pub fn covers(&self, requirement: &Capability) -> bool {
        if self.exact.contains(requirement) {
            return true;
        }
        match requirement {
            Capability::FsRead(s) => self.fs_read_any || fs_dirs_cover(&self.fs_read_dirs, s),
            Capability::FsWrite(s) => self.fs_write_any || fs_dirs_cover(&self.fs_write_dirs, s),
            Capability::EnvRead(s) => {
                self.env_any
                    || self
                        .env_prefix_lens
                        .iter()
                        .any(|len| s.get(..*len).is_some_and(|p| self.env_prefixes.contains(p)))
            }
            Capability::ProcessSpawn(s) => {
                self.spawn_any
                    || self.spawn_prefix_lens.iter().any(|len| {
                        s.get(..*len).is_some_and(|p| self.spawn_prefixes.contains(p))
                    })
            }
            Capability::NetHttp(s) => self.http.covers(s),
            Capability::NetWs(s) => self.ws.covers(s),
            Capability::NetConnect(s) => self.connect.covers(s),
            Capability::NetListen(s) => self.listen.covers(s),
            Capability::Cffi(_) => self.cffi_any,
            _ => false,
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Capability::Clock => f.write_str("clock"),
            Capability::Random => f.write_str("random"),
            Capability::FsRead(p) => write!(f, "fs:read:{p}"),
            Capability::FsWrite(p) => write!(f, "fs:write:{p}"),
            Capability::FsDelegated => f.write_str("fs:delegated"),
            Capability::NetHttp(p) => write!(f, "net:http:{p}"),
            Capability::NetWs(p) => write!(f, "net:ws:{p}"),
            Capability::NetConnect(p) => write!(f, "net:connect:{p}"),
            Capability::NetListen(p) => write!(f, "net:listen:{p}"),
            Capability::NetResolve => f.write_str("net:resolve"),
            Capability::NetDelegated => f.write_str("net:delegated"),
            Capability::EnvRead(v) => write!(f, "env:read:{v}"),
            Capability::ProcessSpawn(b) => write!(f, "process:spawn:{b}"),
            Capability::TermWrite => f.write_str("term:write"),
            Capability::TermRead => f.write_str("term:read"),
            Capability::TermRaw => f.write_str("term:raw"),
            Capability::Cffi(lib) => write!(f, "c-ffi:{lib}"),
            Capability::RawPointers => f.write_str("raw-pointers"),
            Capability::NativeHost => f.write_str("native-host"),
        }
    }
}

fn check_fs_scope(s: &str, scope: &str) -> Result<(), String> {
    if scope.is_empty() {
        return Err(format!(
            "bad capability `{s}`: missing path scope, use an exact file path or `<dir>/**`"
        ));
    }
    if scope.split('/').any(|seg| seg == "..") {
        return Err(format!(
            "bad capability `{s}`: `..` is not allowed in a path scope, name the exact file or `<dir>/**`"
        ));
    }
    if scope == "*" {
        return Ok(());
    }
    if let Some(dir) = scope.strip_suffix("/**") {
        if dir.contains('*') {
            return Err(format!(
                "bad capability `{s}`: only a terminal `/**` is allowed, use an exact file path or `<dir>/**`"
            ));
        }
        return Ok(());
    }
    if scope.contains('*') {
        return Err(format!(
            "bad capability `{s}`: mid-pattern globs are rejected, use an exact file path or `<dir>/**`"
        ));
    }
    Ok(())
}

fn check_url_scope(s: &str, scope: &str) -> Result<(), String> {
    if scope.is_empty() {
        return Err(format!("bad capability `{s}`: missing URL prefix scope"));
    }
    if scope == "*" {
        return Ok(());
    }
    if scope.chars().any(char::is_whitespace) {
        return Err(format!("bad capability `{s}`: URL prefix scope must not contain whitespace"));
    }
    let Some((scheme, rest)) = scope.split_once("://") else {
        return Err(format!(
            "bad capability `{s}`: not a URL prefix, use `scheme://host` plus an optional path prefix ending in `/*`"
        ));
    };
    let scheme_ok = !scheme.is_empty()
        && scheme
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !scheme_ok {
        return Err(format!("bad capability `{s}`: invalid URL scheme"));
    }
    let (hostport, path) = match rest.split_once('/') {
        Some((h, p)) => (h, Some(p)),
        None => (rest, None),
    };
    if hostport.is_empty() {
        return Err(format!("bad capability `{s}`: missing host in URL prefix"));
    }
    if let Some(path) = path {
        if path.matches('*').count() > 1
            || (path.contains('*') && path != "*" && !path.ends_with("/*"))
        {
            return Err(format!(
                "bad capability `{s}`: a URL path prefix may only end in `/*`"
            ));
        }
        if path.split('/').any(|seg| seg == "..") {
            return Err(format!(
                "bad capability `{s}`: `..` is not allowed in a URL prefix"
            ));
        }
    }
    Ok(())
}

fn check_port(s: &str, port: &str) -> Result<(), String> {
    if port == "*" {
        return Ok(());
    }
    let valid = |p: &str| {
        !p.is_empty()
            && p.bytes().all(|b| b.is_ascii_digit())
            && p.parse::<u32>().is_ok_and(|v| (1..=65535).contains(&v))
    };
    if let Some((lo, hi)) = port.split_once('-') {
        if valid(lo) && valid(hi) && lo.parse::<u32>().unwrap() <= hi.parse::<u32>().unwrap() {
            return Ok(());
        }
        return Err(format!(
            "bad capability `{s}`: invalid port range `{port}`, use a port, `*`, or `low-high`"
        ));
    }
    if valid(port) {
        return Ok(());
    }
    Err(format!(
        "bad capability `{s}`: invalid port `{port}`, use a port, `*`, or `low-high`"
    ))
}

fn check_host_scope(s: &str, scope: &str, require_port: &str) -> Result<(), String> {
    if scope.is_empty() {
        return Err(format!("bad capability `{s}`: missing host scope"));
    }
    if scope.contains('/') {
        return Err(format!(
            "bad capability `{s}`: a host scope takes a hostname or IP literal with an optional port, no scheme or path"
        ));
    }
    if scope.chars().any(char::is_whitespace) {
        return Err(format!("bad capability `{s}`: host scope must not contain whitespace"));
    }
    let (host, port) = split_host_port(scope);
    if host.is_empty() {
        return Err(format!("bad capability `{s}`: missing host"));
    }
    if host == "*" {
    } else if let Some(suffix) = host.strip_prefix("*.") {
        if suffix.is_empty()
            || suffix.contains('*')
            || !suffix
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        {
            return Err(format!("bad capability `{s}`: invalid host suffix wildcard"));
        }
    } else if host.contains('*') {
        return Err(format!(
            "bad capability `{s}`: `*` is only allowed as the whole host or as a `*.` suffix"
        ));
    } else if host.starts_with('[') {
        if !host.ends_with(']') {
            return Err(format!("bad capability `{s}`: invalid bracketed host"));
        }
    } else if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err(format!("bad capability `{s}`: invalid host pattern"));
    }
    if let Some(port) = port {
        check_port(s, port)?;
    } else if !require_port.is_empty() {
        return Err(format!(
            "bad capability `{s}`: `{require_port}` requires a host and a port, use `<host>:<port>`"
        ));
    }
    Ok(())
}

fn check_env_scope(s: &str, scope: &str) -> Result<(), String> {
    if scope.is_empty() {
        return Err(format!(
            "bad capability `{s}`: missing env name scope, use an exact name, a `PREFIX*` pattern, or `*`"
        ));
    }
    let name = scope.strip_suffix('*').unwrap_or(scope);
    let stars_ok = scope == "*" || !name.contains('*');
    let name_ok = name.is_empty()
        && scope == "*"
        || (!name.is_empty()
            && name
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_'));
    if !stars_ok || !name_ok {
        return Err(format!(
            "bad capability `{s}`: env names match `[A-Za-z_][A-Za-z0-9_]*`, a `PREFIX*` pattern, or `*`"
        ));
    }
    Ok(())
}

fn check_process_scope(s: &str, scope: &str) -> Result<(), String> {
    if scope.is_empty() {
        return Err(format!(
            "bad capability `{s}`: missing binary name, use `process:spawn:<binary>`"
        ));
    }
    if scope.contains('/') || scope.contains('\\') {
        return Err(format!(
            "bad capability `{s}`: `process:spawn:` takes a binary basename, not a path"
        ));
    }
    if scope.chars().any(char::is_whitespace) {
        return Err(format!("bad capability `{s}`: binary name must not contain whitespace"));
    }
    let name = scope.strip_suffix('*').unwrap_or(scope);
    if name.contains('*') || scope == ".." {
        return Err(format!(
            "bad capability `{s}`: use an exact binary basename, a name prefix ending in `*`, or `*`"
        ));
    }
    Ok(())
}

fn check_cffi_scope(s: &str, scope: &str) -> Result<(), String> {
    if scope.is_empty() {
        return Err(format!(
            "bad capability `{s}`: `c-ffi:` requires a library name, use `c-ffi:<library>` or `c-ffi:*`"
        ));
    }
    if scope == "*" {
        return Ok(());
    }
    if scope.contains('*')
        || scope.contains('/')
        || scope.contains('\\')
        || scope.contains(':')
        || scope.chars().any(char::is_whitespace)
    {
        return Err(format!(
            "bad capability `{s}`: `c-ffi:` takes one library name (or `*`), use `c-ffi:<library>`"
        ));
    }
    Ok(())
}

impl std::str::FromStr for Capability {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "env:dump" {
            return Err(
                "`env:dump` is retired: use `env:read:*` (`env:read:<pattern>`)".to_string(),
            );
        }
        if s == "unsafe:ffi" || s.starts_with("unsafe:ffi:") {
            return Err(
                "`unsafe:ffi` is retired: use `c-ffi:<library>` naming the library, for example `c-ffi:c`"
                    .to_string(),
            );
        }
        if s == "unsafe:raw_memory" || s.starts_with("unsafe:raw_memory:") {
            return Err("`unsafe:raw_memory` is retired: use `raw-pointers`".to_string());
        }
        if s.starts_with("unsafe:") {
            return Err(format!(
                "unknown capability `{s}`: `unsafe:` kinds are retired, use `c-ffi:<library>` or `raw-pointers`"
            ));
        }
        if s == "sys:exec" {
            return Err(
                "`sys:exec` is retired: use `process:spawn:<binary>` naming the binary basename"
                    .to_string(),
            );
        }
        if let Some(scope) = s.strip_prefix("sys:exec:") {
            return Err(format!(
                "`sys:exec:{scope}` is retired: use `process:spawn:{scope}`"
            ));
        }
        if s == "net" {
            return Err(
                "bare `net` is not a permission: use `net:http:<url-prefix>` for fetch or `net:connect:<host>` for raw sockets"
                    .to_string(),
            );
        }
        for bare in [
            "clock",
            "random",
            "raw-pointers",
            "native-host",
            "net:resolve",
            "fs:delegated",
            "net:delegated",
            "term:read",
            "term:write",
            "term:raw",
        ] {
            if s.starts_with(&format!("{bare}:")) {
                return Err(format!("bad capability `{s}`: `{bare}` takes no scope"));
            }
        }
        match s {
            "clock" => return Ok(Capability::Clock),
            "random" => return Ok(Capability::Random),
            "raw-pointers" => return Ok(Capability::RawPointers),
            "native-host" => return Ok(Capability::NativeHost),
            "net:resolve" => return Ok(Capability::NetResolve),
            "fs:delegated" => return Ok(Capability::FsDelegated),
            "net:delegated" => return Ok(Capability::NetDelegated),
            "term:write" => return Ok(Capability::TermWrite),
            "term:read" => return Ok(Capability::TermRead),
            "term:raw" => return Ok(Capability::TermRaw),
            _ => {}
        }
        if let Some(lib) = s.strip_prefix("c-ffi:") {
            check_cffi_scope(s, lib)?;
            return Ok(Capability::Cffi(lib.to_string()));
        }
        let mut parts = s.splitn(3, ':');
        let (domain, action, scope) = match (parts.next(), parts.next(), parts.next()) {
            (Some(d), Some(a), Some(sc)) => (d, a, sc),
            _ => return Err(format!("bad capability `{s}`")),
        };
        match (domain, action) {
            ("fs", "read") => {
                check_fs_scope(s, scope)?;
                Ok(Capability::FsRead(scope.to_string()))
            }
            ("fs", "write") => {
                check_fs_scope(s, scope)?;
                Ok(Capability::FsWrite(scope.to_string()))
            }
            ("net", "http") => {
                check_url_scope(s, scope)?;
                Ok(Capability::NetHttp(scope.to_string()))
            }
            ("net", "ws") => {
                check_url_scope(s, scope)?;
                Ok(Capability::NetWs(scope.to_string()))
            }
            ("net", "connect") => {
                check_host_scope(s, scope, "")?;
                Ok(Capability::NetConnect(scope.to_string()))
            }
            ("net", "listen") => {
                check_host_scope(s, scope, "net:listen:")?;
                Ok(Capability::NetListen(scope.to_string()))
            }
            ("env", "read") => {
                check_env_scope(s, scope)?;
                Ok(Capability::EnvRead(scope.to_string()))
            }
            ("process", "spawn") => {
                check_process_scope(s, scope)?;
                Ok(Capability::ProcessSpawn(scope.to_string()))
            }
            _ => Err(format!("unknown capability `{s}`")),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CallTraceNode {
    pub file: String,
    pub line: usize,
    pub col: usize,
    pub symbol: String,
    pub expression_snippet: String,
}

#[derive(Debug, Clone)]
pub struct CallChain {
    pub capability: Capability,
    pub is_delegated: bool,
    pub is_dynamic: bool,
    pub nodes: Vec<CallTraceNode>,
}

#[derive(Debug, Clone)]
pub struct CapabilityAnalysisReport {
    pub tier: CapabilityTier,
    pub capabilities: Vec<Capability>,
    pub traces: Vec<CallChain>,
}

#[derive(Debug, Clone)]
pub enum SecurityDiagnostic {
    S101 { message: String },
    S102 { message: String },
    S201 { message: String, span: Span },
    S301 { message: String },
    S401 { message: String },
    S501 { fuel_limit: u64 },
}

fn s201(domain: &str, symbol: &str, span: Span) -> SecurityDiagnostic {
    SecurityDiagnostic::S201 {
        message: format!("untrusted path mutation: delegated argument modified before reaching `{domain}` sink `{symbol}`; pass it through untouched or request an ambient grant"),
        span,
    }
}

impl SecurityDiagnostic {
    pub fn code(&self) -> Code {
        match self {
            SecurityDiagnostic::S101 { .. } => Code::S101,
            SecurityDiagnostic::S102 { .. } => Code::S102,
            SecurityDiagnostic::S201 { .. } => Code::S201,
            SecurityDiagnostic::S301 { .. } => Code::S301,
            SecurityDiagnostic::S401 { .. } => Code::S401,
            SecurityDiagnostic::S501 { .. } => Code::S501,
        }
    }

    pub fn message(&self) -> String {
        match self {
            SecurityDiagnostic::S101 { message }
            | SecurityDiagnostic::S102 { message }
            | SecurityDiagnostic::S201 { message, .. }
            | SecurityDiagnostic::S301 { message }
            | SecurityDiagnostic::S401 { message } => message.clone(),
            SecurityDiagnostic::S501 { fuel_limit } => {
                format!("capability analysis fuel exhausted (limit {fuel_limit})")
            }
        }
    }

    pub fn to_diagnostic(&self, span: Span) -> Diagnostic {
        match self {
            SecurityDiagnostic::S201 { span: inner, .. } => {
                Diagnostic::new(self.code(), self.message()).with_span(*inner)
            }
            _ => Diagnostic::new(self.code(), self.message()).with_span(span),
        }
    }
}

impl fmt::Display for SecurityDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Taint {
    Param,
    Literal(String),
    Derived,
    Ambient,
}

fn is_delegated_taint(t: &Taint) -> bool {
    matches!(t, Taint::Param | Taint::Derived)
}

fn is_dynamic_taint(t: &Taint) -> bool {
    matches!(t, Taint::Ambient | Taint::Derived)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sink {
    FsReadArg(usize),
    FsReadDirArg(usize),
    FsWriteArg(usize),
    FsOpen,
    NetHttpArg(usize),
    NetWsArg(usize),
    NetConnectArg(usize, usize),
    NetListenArg(usize, usize),
    NetResolveArg(usize),
    Clock,
    Random,
    SysExecArg(usize),
    EnvReadArg(usize),
    EnvDump,
    TermWrite,
    TermRead,
    TermRaw,
    TermReadWrite,
}

fn macro_sink(name: &str) -> Option<Capability> {
    match name.rsplit('.').next().unwrap_or(name) {
        "print" | "println" | "eprint" | "eprintln" => Some(Capability::TermWrite),
        _ => None,
    }
}

fn sink_for(dotted: &str) -> Option<Sink> {
    Some(match dotted {
        "File.open" => Sink::FsOpen,
        "fs.mmap" => Sink::FsOpen,
        "File.read" | "File.readText" | "File.readBytes" | "File.lines" | "File.exists"
        | "File.seek" | "File.tell" | "File.len" | "Path.exists" | "Path.isFile"
        | "Path.isDir" => Sink::FsReadArg(0),
        "fs.readDir" | "fs.glob" | "fs.readDirAsync" | "fs.globAsync" => Sink::FsReadDirArg(0),
        "fs.stat" | "fs.exists" | "fs.isFile" | "fs.isDir"
        | "fs.readLink" | "fs.readText" | "fs.readBytes" | "fs.readTextAsync"
        | "fs.readBytesAsync" | "fs.statAsync" => Sink::FsReadArg(0),
        "fs.mkdir" | "fs.mkdirAll" | "fs.remove" | "fs.removeAll" | "fs.copy"
        | "fs.move" | "fs.rename" | "fs.truncate" | "fs.chmod" | "fs.symlink"
        | "fs.fsync" | "fs.writeText" | "fs.writeBytes" | "fs.writeTextAsync"
        | "fs.writeBytesAsync" | "fs.copyAsync" | "fs.moveAsync" | "fs.renameAsync" => Sink::FsWriteArg(0),
        "File.write" | "File.writeText" | "File.writeBytes" | "File.append" | "File.create" | "File.remove"
        | "File.truncate" | "Path.remove" => Sink::FsWriteArg(0),
        "fetch" | "Request" => Sink::NetHttpArg(0),
        "WebSocket" => Sink::NetWsArg(0),
        "Process.spawn" | "Process.run" => Sink::SysExecArg(0),
        "Env.get" | "Env.has" | "env.get" | "env.has" => Sink::EnvReadArg(0),
        "Env.all" | "Env.allEnv" | "env.all" => Sink::EnvDump,
        "io.write" | "io.writeRaw" | "io.writeError" | "io.clear" | "io.stdout" | "io.stderr" | "__rnx_io_pretty" | "__rnx_io_warn_missing_arg" => Sink::TermWrite,
        "io.read" | "io.readLine" | "io.stdin" | "io.isTTY" | "io.width" | "io.height" | "io.colorProfile" => Sink::TermRead,
        "io.setRawMode" => Sink::TermRaw,
        "File.fromHandle" => Sink::TermReadWrite,
        _ => match dotted.rsplit_once('.').map(|(_, m)| m) {
            Some("writeText") | Some("writeBytes") => Sink::TermWrite,
            Some("readText") | Some("readBytes") => Sink::TermRead,
            _ => return None,
        },
    })
}

fn is_raw_memory_type(ty: &Type) -> bool {
    if ty.path.iter().any(|s| &**s == "Pointer" || &**s == "Address") {
        return true;
    }
    ty.args.iter().any(is_raw_memory_type)
        || ty.tuple.iter().any(is_raw_memory_type)
        || ty.union.iter().any(is_raw_memory_type)
        || ty.fn_sig.as_ref().is_some_and(|s| {
            s.params.iter().any(is_raw_memory_type)
                || s.ret.as_ref().is_some_and(|r| is_raw_memory_type(r))
        })
}

fn line_starts(source: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (i, b) in source.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}

fn line_col(source: &str, starts: &[usize], offset: u32) -> (usize, usize) {
    let offset = (offset as usize).min(source.len());
    let idx = match starts.binary_search(&offset) {
        Ok(i) => i,
        Err(i) => i.saturating_sub(1),
    };
    (idx + 1, offset - starts[idx] + 1)
}

fn snippet(source: &str, span: Span) -> String {
    let start = (span.start as usize).min(source.len());
    let end = (span.end as usize).min(source.len()).max(start);
    let raw: String = source[start..end].chars().take(SNIPPET_MAX).collect();
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn signature_of(source: &str, span: Span) -> String {
    let start = (span.start as usize).min(source.len());
    let end = (span.end as usize).min(source.len()).max(start);
    let text = &source[start..end];
    let open = match text.find('(') {
        Some(i) => i,
        None => {
            let first = text.lines().next().unwrap_or(text).trim();
            return cap_sig(first);
        }
    };
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut close = None;
    let mut i = open;
    let mut in_str = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'\\' {
                i += 1;
            } else if b == b'"' {
                in_str = false;
            }
        } else if b == b'"' {
            in_str = true;
        } else if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
            if depth == 0 {
                close = Some(i);
                break;
            }
        }
        i += 1;
    }
    let mut sig_end = close.map(|c| c + 1).unwrap_or(bytes.len());
    let mut angle = 0usize;
    let mut square = 0usize;
    let mut paren = 0usize;
    let mut j = sig_end;
    let mut instr = false;
    while j < bytes.len() {
        let b = bytes[j];
        if instr {
            if b == b'\\' {
                j += 1;
            } else if b == b'"' {
                instr = false;
            }
        } else if b == b'"' {
            instr = true;
        } else if b == b'<' {
            angle += 1;
        } else if b == b'>' {
            angle = angle.saturating_sub(1);
        } else if b == b'[' {
            square += 1;
        } else if b == b']' {
            square = square.saturating_sub(1);
        } else if b == b'(' {
            paren += 1;
        } else if b == b')' {
            paren = paren.saturating_sub(1);
        } else if b == b'{' && angle == 0 && square == 0 && paren == 0 {
            sig_end = j;
            break;
        }
        j += 1;
    }
    cap_sig(text[..sig_end].trim_end().strip_suffix('{').unwrap_or(text[..sig_end].trim_end()).trim())
}

fn cap_sig(sig: &str) -> String {
    let flat = sig.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > SIG_MAX {
        let capped: String = flat.chars().take(SIG_MAX - 3).collect();
        format!("{capped}...")
    } else {
        flat
    }
}

fn url_exact(literal: &str) -> String {
    let no_frag = literal.split('#').next().unwrap_or(literal);
    let no_query = no_frag.split('?').next().unwrap_or(no_frag);
    match no_query.split_once("://") {
        Some((scheme, rest)) => {
            let lower_scheme = scheme.to_ascii_lowercase();
            let (host, path) = match rest.split_once('/') {
                Some((host, path)) => (host.to_ascii_lowercase(), format!("/{path}")),
                None => (rest.to_ascii_lowercase(), String::new()),
            };
            format!("{lower_scheme}://{host}{path}")
        }
        None => no_query.to_string(),
    }
}

fn fs_scope_pattern(scope: String) -> String {
    if scope.split('/').any(|seg| seg == "..") {
        "*".to_string()
    } else {
        scope
    }
}

fn fs_dir_pattern(literal: &str) -> String {
    let base = literal.split('*').next().unwrap_or(literal);
    let dir = base.trim_end_matches('/');
    if dir.is_empty() {
        if literal.starts_with('/') {
            "/**".to_string()
        } else {
            "*".to_string()
        }
    } else {
        fs_scope_pattern(format!("{dir}/**"))
    }
}

fn fs_exact(literal: &str) -> String {
    if literal.contains('*') {
        fs_dir_pattern(literal)
    } else {
        fs_scope_pattern(literal.to_string())
    }
}

fn binary_name(literal: &str) -> String {
    literal
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(literal)
        .to_string()
}

#[derive(Clone)]
struct FnInfo<'a> {
    id: u32,
    name: String,
    params: Vec<String>,
    is_entry: bool,
    decl_span: Span,
    body: &'a FnBody,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecordKind {
    Direct,
    Sink,
}

enum MemoRecord {
    Direct(CallTraceNode),
    Sink {
        internal: Vec<CallTraceNode>,
        sink: CallTraceNode,
    },
}

struct MemoFinding {
    capability: Capability,
    is_delegated: bool,
    is_dynamic: bool,
    file: usize,
    span: Span,
    record: MemoRecord,
}

struct MemoSummary {
    findings: Vec<MemoFinding>,
    attempted: BTreeSet<(usize, String)>,
    above: BTreeSet<(usize, String)>,
}

struct CaptureFrame {
    nodes_len: usize,
    trace_len: usize,
    findings: Vec<MemoFinding>,
    attempted: BTreeSet<(usize, String)>,
    valid: bool,
}

type MemoMap = BTreeMap<(u32, Vec<Taint>), Arc<MemoSummary>>;

#[derive(Debug, Clone)]
pub(crate) enum ImportTarget {
    Runtime { sym: String },
    Fn { file: usize, name: String },
    Native,
    External,
}

struct FileCtx<'a> {
    display: String,
    source: &'a str,
    line_starts: Vec<usize>,
    aliases: BTreeMap<String, ImportTarget>,
    namespaces: BTreeMap<String, usize>,
    stars: Vec<usize>,
}

struct Analyzer<'a> {
    files: Arc<Vec<FileCtx<'a>>>,
    fns: Arc<BTreeMap<usize, BTreeMap<String, FnInfo<'a>>>>,
    order: Vec<(usize, String)>,
    caps: BTreeSet<Capability>,
    traces: Vec<CallChain>,
    trace_keys: Vec<(usize, Capability, u32)>,
    trace: Vec<(usize, String, Span)>,
    tail_index: Arc<BTreeMap<usize, BTreeMap<String, Option<(usize, String)>>>>,
    seen_base: Option<Arc<BTreeSet<(usize, Capability, u32)>>>,
    seen_trace: BTreeSet<(usize, Capability, u32)>,
    fuel: u64,
    fuel_limit: u64,
    next_fn_id: u32,
    memo: Arc<Mutex<MemoMap>>,
    captures: Vec<CaptureFrame>,
    scratch_pool: Vec<String>,
}

enum WalkTask {
    Entry {
        file: usize,
        name: String,
        origin: CallTraceNode,
        nparams: usize,
    },
    Top {
        file: usize,
    },
}

struct WalkOutcome {
    burns: u64,
    keys: Vec<(usize, Capability, u32)>,
    traces: Vec<CallChain>,
    error: Option<SecurityDiagnostic>,
}

impl<'a> Analyzer<'a> {
    fn fns_mut(&mut self) -> &mut BTreeMap<usize, BTreeMap<String, FnInfo<'a>>> {
        if Arc::get_mut(&mut self.fns).is_none() {
            let cloned = (*self.fns).clone();
            self.fns = Arc::new(cloned);
        }
        Arc::get_mut(&mut self.fns).expect("sole owner ensured above")
    }

    fn walk_clone(
        &self,
        fuel_cap: u64,
        seen_base: &Arc<BTreeSet<(usize, Capability, u32)>>,
    ) -> Analyzer<'a> {
        Analyzer {
            files: self.files.clone(),
            fns: self.fns.clone(),
            order: Vec::new(),
            caps: BTreeSet::new(),
            traces: Vec::new(),
            trace_keys: Vec::new(),
            trace: Vec::new(),
            tail_index: self.tail_index.clone(),
            seen_base: Some(seen_base.clone()),
            seen_trace: BTreeSet::new(),
            fuel: fuel_cap,
            fuel_limit: fuel_cap,
            next_fn_id: 0,
            memo: self.memo.clone(),
            captures: Vec::new(),
            scratch_pool: Vec::new(),
        }
    }

    fn burn(&mut self) -> Result<(), SecurityDiagnostic> {
        if self.fuel == 0 {
            return Err(SecurityDiagnostic::S501 {
                fuel_limit: self.fuel_limit,
            });
        }
        self.fuel -= 1;
        Ok(())
    }

    fn fn_info<'b>(&'b self, f: usize, name: &str) -> Option<&'b FnInfo<'a>> {
        self.fns.get(&f).and_then(|names| names.get(name))
    }

    fn node(&self, f: usize, symbol: &str, span: Span) -> CallTraceNode {
        let (line, col) = line_col(self.files[f].source, &self.files[f].line_starts, span.start);
        CallTraceNode {
            file: self.files[f].display.clone(),
            line,
            col,
            symbol: symbol.to_string(),
            expression_snippet: snippet(self.files[f].source, span),
        }
    }

    fn build_tail_index(&mut self) {
        let mut index: BTreeMap<usize, BTreeMap<String, Option<(usize, String)>>> = BTreeMap::new();
        for (file, names) in self.fns.iter() {
            let by_tail = index.entry(*file).or_default();
            for name in names.keys() {
                let tail = name.rsplit('.').next().unwrap_or(name);
                match by_tail.get_mut(tail) {
                    Some(slot) => *slot = None,
                    None => {
                        by_tail.insert(tail.to_string(), Some((*file, name.clone())));
                    }
                }
            }
        }
        self.tail_index = Arc::new(index);
    }

    fn origin_node(&self, f: usize, symbol: &str, span: Span) -> CallTraceNode {
        let (line, col) = line_col(self.files[f].source, &self.files[f].line_starts, span.start);
        CallTraceNode {
            file: self.files[f].display.clone(),
            line,
            col,
            symbol: symbol.to_string(),
            expression_snippet: signature_of(self.files[f].source, span),
        }
    }

    fn record(
        &mut self,
        f: usize,
        capability: Capability,
        is_delegated: bool,
        is_dynamic: bool,
        nodes: Vec<CallTraceNode>,
        span: Span,
        kind: RecordKind,
    ) {
        if let Some(frame) = self.captures.last_mut() {
            let captured = match kind {
                RecordKind::Direct => {
                    if nodes.len() == frame.nodes_len + 1 {
                        Some(MemoRecord::Direct(nodes[frame.nodes_len].clone()))
                    } else {
                        None
                    }
                }
                RecordKind::Sink => {
                    let start = frame.nodes_len + frame.trace_len;
                    if nodes.len() > start {
                        let sink = nodes[nodes.len() - 1].clone();
                        let internal = nodes[start..nodes.len() - 1].to_vec();
                        Some(MemoRecord::Sink { internal, sink })
                    } else {
                        None
                    }
                }
            };
            match captured {
                // Findings are flattened transitively into summaries, so the
                // same sink reached through repeated calls would multiply
                // into a summary on every level and replay would charge per
                // duplicate. Trace recording already keeps only the first
                // finding per key, so keep only the first here too.
                Some(record) => {
                    let is_sink = matches!(record, MemoRecord::Sink { .. });
                    let dup = frame.findings.iter().any(|x| {
                        x.file == f
                            && x.capability == capability
                            && x.span.start == span.start
                            && x.is_delegated == is_delegated
                            && x.is_dynamic == is_dynamic
                            && matches!(x.record, MemoRecord::Sink { .. }) == is_sink
                    });
                    if !dup {
                        frame.findings.push(MemoFinding {
                            capability: capability.clone(),
                            is_delegated,
                            is_dynamic,
                            file: f,
                            span,
                            record,
                        });
                    }
                }
                None => frame.valid = false,
            }
        }
        let key = (f, capability.clone(), span.start);
        if self.seen_trace.contains(&key)
            || self.seen_base.as_ref().is_some_and(|base| base.contains(&key))
        {
            return;
        }
        self.seen_trace.insert(key.clone());
        self.caps.insert(capability.clone());
        self.trace_keys.push(key);
        self.traces.push(CallChain {
            capability,
            is_delegated,
            is_dynamic,
            nodes,
        });
    }

    fn note_attempt(&mut self, file: usize, name: &str) {
        if let Some(frame) = self.captures.last_mut() {
            frame.attempted.insert((file, name.to_string()));
        }
    }

    fn merge_attempted(&mut self, attempted: &BTreeSet<(usize, String)>) {
        if let Some(frame) = self.captures.last_mut() {
            frame.attempted.extend(attempted.iter().cloned());
        }
    }

    fn replay_finding(&mut self, finding: &MemoFinding, nodes: &[CallTraceNode]) {
        match &finding.record {
            MemoRecord::Direct(node) => {
                let mut full = nodes.to_vec();
                full.push(node.clone());
                self.record(
                    finding.file,
                    finding.capability.clone(),
                    finding.is_delegated,
                    finding.is_dynamic,
                    full,
                    finding.span,
                    RecordKind::Direct,
                );
            }
            MemoRecord::Sink { internal, sink } => {
                let mut full = nodes.to_vec();
                let trace = self.trace.clone();
                for (tf, sym, span) in &trace {
                    full.push(self.node(*tf, sym, *span));
                }
                full.extend(internal.iter().cloned());
                full.push(sink.clone());
                self.record(
                    finding.file,
                    finding.capability.clone(),
                    finding.is_delegated,
                    finding.is_dynamic,
                    full,
                    finding.span,
                    RecordKind::Sink,
                );
            }
        }
    }
}

fn dotted_name_into(expr: &Expr, out: &mut String) -> bool {
    let mark = out.len();
    match expr {
        Expr::Ident(n) => {
            out.push_str(n);
            true
        }
        Expr::This => {
            out.push_str("this");
            true
        }
        Expr::Super => {
            out.push_str("super");
            true
        }
        Expr::Member { base, field } => {
            if !dotted_name_into(&base.node, out) {
                out.truncate(mark);
                return false;
            }
            out.push('.');
            out.push_str(field);
            true
        }
        _ => {
            out.truncate(mark);
            false
        }
    }
}

fn mode_tail(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Ident(n) => n.rsplit('.').next().map(|s| s.to_string()),
        Expr::Member { field, .. } => Some(field.to_string()),
        _ => None,
    }
}

pub fn analyze(
    module: &Module,
    source: &str,
    file: &str,
) -> Result<CapabilityAnalysisReport, SecurityDiagnostic> {
    analyze_with_fuel(module, source, file, DEFAULT_FUEL)
}

pub fn analyze_with_fuel(
    module: &Module,
    source: &str,
    file: &str,
    fuel: u64,
) -> Result<CapabilityAnalysisReport, SecurityDiagnostic> {
    let input = GraphInput {
        path: std::path::PathBuf::from(file),
        module,
        source,
    };
    let report = analyze_file_graph(&[input], fuel)?;
    Ok(report)
}

pub struct GraphInput<'a> {
    pub path: std::path::PathBuf,
    pub module: &'a Module,
    pub source: &'a str,
}

pub fn analyze_file_graph(
    files: &[GraphInput],
    fuel: u64,
) -> Result<CapabilityAnalysisReport, SecurityDiagnostic> {
    let total_fuel = fuel.saturating_mul(files.len().max(1) as u64);
    let index: BTreeMap<std::path::PathBuf, usize> = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.path.clone(), i))
        .collect();
    let index_ref: BTreeMap<&std::path::Path, usize> = index
        .iter()
        .map(|(p, i)| (p.as_path(), *i))
        .collect();
    let file_ctxs: Vec<FileCtx> = if files.len() > 1 {
        use rayon::prelude::*;
        files
            .par_iter()
            .map(|f| make_file_ctx(f, &index_ref))
            .collect()
    } else {
        files.iter().map(|f| make_file_ctx(f, &index_ref)).collect()
    };
    let mut an = Analyzer {
        files: Arc::new(file_ctxs),
        fns: Arc::new(BTreeMap::new()),
        order: Vec::new(),
        caps: BTreeSet::new(),
        traces: Vec::new(),
        trace_keys: Vec::new(),
        trace: Vec::new(),
        tail_index: Arc::new(BTreeMap::new()),
        seen_base: None,
        seen_trace: BTreeSet::new(),
        fuel: total_fuel,
        fuel_limit: total_fuel,
        next_fn_id: 0,
        memo: Arc::new(Mutex::new(BTreeMap::new())),
        captures: Vec::new(),
        scratch_pool: Vec::new(),
    };
    for (i, input) in files.iter().enumerate() {
        collect_fns(&mut an, i, input.module)?;
    }
    an.build_tail_index();
    let entries: Vec<(usize, String)> = an
        .order
        .iter()
        .filter(|(f, n)| an.fn_info(*f, n).is_some_and(|info| info.is_entry))
        .cloned()
        .collect();
    let mut tasks: Vec<WalkTask> = Vec::new();
    for (f, entry) in entries {
        let (origin, nparams) = {
            let info = an.fn_info(f, &entry).expect("registered entry");
            (an.origin_node(f, &entry, info.decl_span), info.params.len())
        };
        tasks.push(WalkTask::Entry {
            file: f,
            name: entry,
            origin,
            nparams,
        });
    }
    for (f, input) in files.iter().enumerate() {
        if input.module.decls.iter().any(|d| matches!(d.node, Decl::Stmt(_))) {
            tasks.push(WalkTask::Top { file: f });
        }
    }
    let remaining_fuel = an.fuel;
    let seen_base = Arc::new(an.seen_trace.clone());
    let run_task = |task: &WalkTask| -> WalkOutcome {
        let mut task_an = an.walk_clone(remaining_fuel, &seen_base);
        let result = match task {
            WalkTask::Entry {
                file,
                name,
                origin,
                nparams,
            } => {
                let mut stack = vec![(*file, name.clone())];
                enter_fn(
                    &mut task_an,
                    *file,
                    name,
                    vec![Taint::Param; *nparams],
                    std::slice::from_ref(origin),
                    &mut stack,
                )
            }
            WalkTask::Top { file } => {
                let f = *file;
                let mut top_stack = vec![(f, "<top-level>".to_string())];
                let mut top_env: Vec<(String, Taint)> = Vec::new();
                let mut outcome: Result<(), SecurityDiagnostic> = Ok(());
                for decl in files[f].module.decls.iter() {
                    if let Decl::Stmt(s) = &decl.node {
                        let origin = task_an.origin_node(f, "<top-level>", decl.span);
                        outcome = walk_stmt(
                            &mut task_an,
                            f,
                            s,
                            &[],
                            &mut top_env,
                            std::slice::from_ref(&origin),
                            &mut top_stack,
                        );
                        if outcome.is_err() {
                            break;
                        }
                    }
                }
                outcome
            }
        };
        let burns = match &result {
            Err(SecurityDiagnostic::S501 { .. }) => remaining_fuel.saturating_add(1),
            _ => remaining_fuel - task_an.fuel,
        };
        let error = result
            .err()
            .filter(|e| !matches!(e, SecurityDiagnostic::S501 { .. }));
        WalkOutcome {
            burns,
            keys: task_an.trace_keys,
            traces: task_an.traces,
            error,
        }
    };
    let outcomes: Vec<WalkOutcome> = if tasks.len() > 1 {
        use rayon::prelude::*;
        tasks.par_iter().map(&run_task).collect()
    } else {
        tasks.iter().map(&run_task).collect()
    };
    let mut prefix_burns: u64 = 0;
    for outcome in outcomes {
        prefix_burns = prefix_burns.saturating_add(outcome.burns);
        if prefix_burns > remaining_fuel {
            return Err(SecurityDiagnostic::S501 {
                fuel_limit: total_fuel,
            });
        }
        if let Some(e) = outcome.error {
            return Err(e);
        }
        for (key, trace) in outcome.keys.into_iter().zip(outcome.traces) {
            if an.seen_trace.insert(key) {
                an.caps.insert(trace.capability.clone());
                an.traces.push(trace);
            }
        }
    }
    let tier = an
        .caps
        .iter()
        .map(|c| c.tier())
        .max()
        .unwrap_or(CapabilityTier::Pure);
    Ok(CapabilityAnalysisReport {
        tier,
        capabilities: an.caps.into_iter().collect(),
        traces: an.traces,
    })
}

fn make_file_ctx<'b>(
    f: &GraphInput<'b>,
    index: &BTreeMap<&std::path::Path, usize>,
) -> FileCtx<'b> {
    let (aliases, namespaces, stars) = build_aliases_for(&f.path, f.module, index);
    FileCtx {
        display: f.path.to_string_lossy().replace('\\', "/"),
        source: f.source,
        line_starts: line_starts(f.source),
        aliases,
        namespaces,
        stars,
    }
}

fn build_aliases_for(
    path: &std::path::Path,
    module: &Module,
    index: &BTreeMap<&std::path::Path, usize>,
) -> (BTreeMap<String, ImportTarget>, BTreeMap<String, usize>, Vec<usize>) {
    let mut aliases: BTreeMap<String, ImportTarget> = BTreeMap::new();
    let mut namespaces: BTreeMap<String, usize> = BTreeMap::new();
    let mut stars: Vec<usize> = Vec::new();
    for decl in module.decls.iter() {
        let import = match &decl.node {
            Decl::Import(d) => d,
            _ => continue,
        };
        match &import.source {
            ImportSource::Native(_) => {
                for local in crate::modules::native_import_locals(&import.clause) {
                    aliases.entry(local).or_insert(ImportTarget::Native);
                }
            }
            ImportSource::Runtime(_) => {
                for local in crate::modules::runtime_import_locals(&import.clause) {
                    let sym = match &import.clause {
                        crate::ast::ImportClause::Named(specs) => specs
                            .iter()
                            .find(|s| crate::modules::import_local_name(s) == local)
                            .map(|s| s.name.to_string())
                            .unwrap_or_else(|| local.clone()),
                        _ => local.clone(),
                    };
                    aliases
                        .entry(local)
                        .or_insert(ImportTarget::Runtime { sym });
                }
            }
            ImportSource::Json(_) | ImportSource::Toml(_) | ImportSource::Rust(_) => {}
            ImportSource::Module(source) => {
                let target = match crate::modules::resolve_import_target(path, source) {
                    Some(t) => t,
                    None => {
                        mark_external(&mut aliases, &import.clause);
                        continue;
                    }
                };
                let Some(&t) = index.get(target.as_path()) else {
                    mark_external(&mut aliases, &import.clause);
                    continue;
                };
                match &import.clause {
                    crate::ast::ImportClause::Named(specs)
                    | crate::ast::ImportClause::DefaultAndNamed(_, specs) => {
                        for spec in specs {
                            let local = crate::modules::import_local_name(spec);
                            aliases.entry(local).or_insert(ImportTarget::Fn {
                                file: t,
                                name: spec.name.to_string(),
                            });
                        }
                    }
                    _ => {}
                }
                match &import.clause {
                    crate::ast::ImportClause::Default(d) => {
                        namespaces.entry(d.to_string()).or_insert(t);
                    }
                    crate::ast::ImportClause::Namespace(ns) => {
                        namespaces.entry(ns.to_string()).or_insert(t);
                    }
                    crate::ast::ImportClause::DefaultAndNamed(d, _) => {
                        namespaces.entry(d.to_string()).or_insert(t);
                    }
                    crate::ast::ImportClause::Star => {
                        if !stars.contains(&t) {
                            stars.push(t);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    (aliases, namespaces, stars)
}

fn mark_external(aliases: &mut BTreeMap<String, ImportTarget>, clause: &crate::ast::ImportClause) {
    match clause {
        crate::ast::ImportClause::Named(specs)
        | crate::ast::ImportClause::DefaultAndNamed(_, specs) => {
            for spec in specs {
                let local = crate::modules::import_local_name(spec);
                aliases.entry(local).or_insert(ImportTarget::External);
            }
        }
        _ => {}
    }
}

fn collect_fns<'a>(
    an: &mut Analyzer<'a>,
    f: usize,
    module: &'a Module,
) -> Result<(), SecurityDiagnostic> {
    let decls: &'a [std::sync::Arc<Spanned<Decl>>] = &module.decls;
    for decl in decls {
        an.burn()?;
        match &decl.node {
            Decl::Fn(func) => {
                register_fn(an, f, func, func.name.to_string(), decl.span)?;
            }
            Decl::Class { name, members, .. } => {
                collect_methods(an, f, name, members)?;
            }
            Decl::Extension { target, members, .. } => {
                let owner = target.path.last().cloned().unwrap_or_default();
                collect_methods(an, f, &owner, members)?;
            }
            Decl::Import(d) => {
                if let ImportSource::Native(lib) = &d.source {
                    let node = an.node(f, &format!("native:{lib}"), decl.span);
                    an.record(f, Capability::Cffi(lib.to_string()), false, false, vec![node], decl.span, RecordKind::Direct);
                }
            }
            Decl::ExportFrom(d) => {
                if let ImportSource::Native(lib) = &d.source {
                    let node = an.node(f, &format!("native:{lib}"), decl.span);
                    an.record(f, Capability::Cffi(lib.to_string()), false, false, vec![node], decl.span, RecordKind::Direct);
                }
            }
            Decl::Const { value, .. } => {
                let mut env = Vec::new();
                let mut stack = vec![(f, String::new())];
                walk_expr(an, f, value, &[], &mut env, &[], &mut stack)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn register_fn<'a>(
    an: &mut Analyzer<'a>,
    f: usize,
    func: &'a FnDecl,
    full: String,
    span: Span,
) -> Result<(), SecurityDiagnostic> {
    let entry = matches!(func.access, Access::Internal | Access::Export);
    if func.is_unsafe {
        let node = an.node(f, &full, span);
        an.record(f, Capability::RawPointers, false, false, vec![node], span, RecordKind::Direct);
    }
    check_params(an, f, &full, &func.params)?;
    an.order.push((f, full.clone()));
    let id = an.next_fn_id;
    an.next_fn_id = an.next_fn_id.saturating_add(1);
    an.fns_mut().entry(f).or_default().insert(
        full.clone(),
        FnInfo {
            id,
            name: full,
            params: func.params.iter().map(|p| p.name.to_string()).collect(),
            is_entry: entry,
            decl_span: span,
            body: &func.body,
        },
    );
    Ok(())
}

fn collect_methods<'a>(
    an: &mut Analyzer<'a>,
    f: usize,
    owner: &str,
    members: &'a [Spanned<ClassMember>],
) -> Result<(), SecurityDiagnostic> {
    for m in members {
        an.burn()?;
        if let ClassMember::Method(func) = &m.node {
            register_fn(an, f, func, format!("{owner}.{}", func.name), m.span)?;
        }
    }
    Ok(())
}

fn check_params(
    an: &mut Analyzer,
    f: usize,
    owner: &str,
    params: &[Param],
) -> Result<(), SecurityDiagnostic> {
    for p in params {
        an.burn()?;
        if let Some(ty) = &p.ty
            && is_raw_memory_type(ty)
        {
            let node = an.node(f, owner, p.span);
            an.record(f, Capability::RawPointers, false, false, vec![node], p.span, RecordKind::Direct);
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub(crate) enum Callee {
    Runtime { sym: String, file: usize },
    Local { file: usize, name: String },
    Native,
    Sink,
}

fn resolve_local<'a>(an: &'a Analyzer<'a>, f: usize, dotted: &str) -> Option<(usize, &'a FnInfo<'a>)> {
    if let Some(info) = an.fn_info(f, dotted) {
        return Some((f, info));
    }
    if !dotted.contains('.') {
        return None;
    }
    let tail = dotted.rsplit('.').next().unwrap_or(dotted);
    match an.tail_index.get(&f).and_then(|by_tail| by_tail.get(tail)) {
        Some(Some((ff, name))) => an.fn_info(*ff, name).map(|info| (*ff, info)),
        _ => None,
    }
}

fn resolve_callee(an: &Analyzer, f: usize, dotted: &str, scratch: &mut String) -> Callee {
    let (head, rest) = match dotted.split_once('.') {
        Some((h, r)) => (h, Some(r)),
        None => (dotted, None),
    };
    if let Some(target) = an.files[f].aliases.get(head) {
        match target {
            ImportTarget::Runtime { sym } => {
                if rest.is_none() {
                    return Callee::Runtime { sym: sym.clone(), file: f };
                }
                return Callee::Sink;
            }
            ImportTarget::Fn { file, name } => {
                let qualified_hit = match rest {
                    None => an.fn_info(*file, name).is_some(),
                    Some(r) => {
                        scratch.clear();
                        scratch.push_str(name);
                        scratch.push('.');
                        scratch.push_str(r);
                        an.fn_info(*file, scratch.as_str()).is_some()
                    }
                };
                if qualified_hit {
                    let owned = match rest {
                        None => name.clone(),
                        Some(_) => scratch.clone(),
                    };
                    return Callee::Local { file: *file, name: owned };
                }
                return Callee::Sink;
            }
            ImportTarget::Native => return Callee::Native,
            ImportTarget::External => return Callee::Sink,
        }
    }
    if let Some(&t) = an.files[f].namespaces.get(head) {
        if let Some(r) = rest
            && an.fn_info(t, r).is_some()
        {
            return Callee::Local { file: t, name: r.to_string() };
        }
        return Callee::Sink;
    }
    if rest.is_none() {
        for &t in &an.files[f].stars {
            if an.fn_info(t, dotted).is_some() {
                return Callee::Local { file: t, name: dotted.to_string() };
            }
        }
    }
    Callee::Sink
}

fn is_std_fs_display(disp: &str) -> bool {
    disp == "@std/fs" || disp.ends_with("/fs/lib.rnx")
}

fn taint_of(
    an: &mut Analyzer,
    f: usize,
    expr: &Spanned<Expr>,
    env: &[(String, Taint)],
    params: &[String],
) -> Result<Taint, SecurityDiagnostic> {
    an.burn()?;
    Ok(match &expr.node {
        Expr::Ident(n) => {
            if let Some((_, t)) = env.iter().rev().find(|(k, _)| k.as_str() == &**n) {
                t.clone()
            } else if params.iter().any(|p| p.as_str() == &**n) {
                Taint::Param
            } else {
                Taint::Ambient
            }
        }
        Expr::Int(n) => Taint::Literal(n.to_string()),
        Expr::UInt(n) => Taint::Literal(n.to_string()),
        Expr::Interp(parts) => {
            let mut out = String::new();
            let mut derived = false;
            for p in parts {
                match p {
                    InterpPart::Text(t) => out.push_str(t),
                    InterpPart::Expr(e) => match taint_of(an, f, e, env, params)? {
                        Taint::Literal(s) => out.push_str(&s),
                        Taint::Param | Taint::Derived => derived = true,
                        Taint::Ambient => return Ok(Taint::Ambient),
                    },
                }
            }
            if derived {
                return Ok(Taint::Derived);
            }
            Taint::Literal(out)
        }
        Expr::Binary { op, lhs, rhs } => {
            if matches!(op, BinOp::Add) {
                match (
                    taint_of(an, f, lhs, env, params)?,
                    taint_of(an, f, rhs, env, params)?,
                ) {
                    (Taint::Literal(a), Taint::Literal(b)) => Taint::Literal(a + &b),
                    (a, b) if is_delegated_taint(&a) || is_delegated_taint(&b) => {
                        Taint::Derived
                    }
                    _ => Taint::Ambient,
                }
            } else {
                Taint::Ambient
            }
        }
        Expr::Call { callee, args, .. } => {
            // @std/fs runs every path through private resolveSandboxPath (RNX_TEST_SANDBOX
            // redirection). Its result is composed from the env root and segments, so
            // generic taint loses the caller's literal path and charges fs:read:*.
            // Treat that one funnel as transparent: charge the wrapped argument.
            let mut dotted = String::new();
            let transparent = dotted_name_into(&callee.node, &mut dotted)
                && dotted.rsplit('.').next() == Some("resolveSandboxPath")
                && args.first().is_some_and(|a| a.name.is_none())
                && resolve_local(an, f, &dotted)
                    .is_some_and(|(tf, _)| is_std_fs_display(&an.files[tf].display));
            if transparent {
                taint_of(an, f, &args[0].value, env, params)?
            } else {
                Taint::Ambient
            }
        }
        _ => Taint::Ambient,
    })
}

fn arg_taints(
    an: &mut Analyzer,
    f: usize,
    args: &[CallArg],
    env: &[(String, Taint)],
    params: &[String],
) -> Result<Vec<Taint>, SecurityDiagnostic> {
    args.iter()
        .map(|a| taint_of(an, f, &a.value, env, params))
        .collect::<Result<Vec<_>, _>>()
}

fn classify_sink(
    an: &mut Analyzer,
    f: usize,
    sink: Sink,
    call_span: Span,
    args: &[CallArg],
    taints: &[Taint],
    nodes: &[CallTraceNode],
    symbol: &str,
) -> Result<(), SecurityDiagnostic> {
    an.burn()?;
    let lit = |i: usize| match taints.get(i) {
        Some(Taint::Literal(s)) => Some(s.clone()),
        _ => None,
    };
    let delegated = |i: usize| matches!(taints.get(i), Some(Taint::Param));
    let mutated = |i: usize| matches!(taints.get(i), Some(Taint::Derived));
    let dynamic = |i: usize| taints.get(i).is_some_and(is_dynamic_taint);
    let port_lit = |i: usize| -> Option<String> {
        if matches!(args.get(i).map(|a| &a.value.node), Some(Expr::Binary { .. })) {
            return None;
        }
        let v: i64 = lit(i)?.parse().ok()?;
        (1..=65535).contains(&v).then(|| v.to_string())
    };
    let sink_file_is_std_fs = is_std_fs_display(&an.files[f].display);
    let mut chain = |cap: Capability, is_delegated: bool, is_dynamic: bool| {
        let mut full = nodes.to_vec();
        let trace = an.trace.clone();
        for (tf, sym, span) in &trace {
            full.push(an.node(*tf, sym, *span));
        }
        full.push(an.node(f, symbol, call_span));
        an.record(f, cap, is_delegated, is_dynamic, full, call_span, RecordKind::Sink);
    };
    match sink {
        Sink::FsReadArg(i) => {
            if delegated(i) {
                chain(Capability::FsDelegated, true, false);
            } else if mutated(i) {
                return Err(s201("fs:read", symbol, call_span));
            } else if let Some(s) = lit(i) {
                chain(Capability::FsRead(fs_exact(&s)), false, false);
            } else {
                chain(Capability::FsRead("*".to_string()), false, true);
            }
        }
        Sink::FsReadDirArg(i) => {
            if delegated(i) {
                chain(Capability::FsDelegated, true, false);
            } else if mutated(i) {
                return Err(s201("fs:read", symbol, call_span));
            } else if let Some(s) = lit(i) {
                chain(Capability::FsRead(fs_dir_pattern(&s)), false, false);
            } else {
                chain(Capability::FsRead("*".to_string()), false, true);
            }
        }
        Sink::FsWriteArg(i) => {
            if delegated(i) {
                chain(Capability::FsDelegated, true, false);
            } else if mutated(i) {
                return Err(s201("fs:write", symbol, call_span));
            } else if let Some(s) = lit(i) {
                chain(Capability::FsWrite(fs_exact(&s)), false, false);
            } else {
                chain(Capability::FsWrite("*".to_string()), false, true);
            }
        }
        Sink::FsOpen => {
            let mode = args.get(1).and_then(|a| mode_tail(&a.value.node));
            let read = mode.as_deref() == Some("Read");
            let write = matches!(mode.as_deref(), Some("Write") | Some("Append"));
            let known = read || write;
            if delegated(0) {
                chain(Capability::FsDelegated, true, false);
            } else if mutated(0) {
                return Err(s201("fs", symbol, call_span));
            } else if let Some(s) = lit(0) {
                let pat = fs_exact(&s);
                if read || !known {
                    chain(Capability::FsRead(pat.clone()), false, false);
                }
                if write || !known {
                    chain(Capability::FsWrite(pat), false, false);
                }
            } else {
                chain(Capability::FsRead("*".to_string()), false, true);
                chain(Capability::FsWrite("*".to_string()), false, true);
            }
        }
        Sink::NetHttpArg(i) => {
            if delegated(i) {
                chain(Capability::NetDelegated, true, false);
            } else if mutated(i) {
                return Err(s201("net:http", symbol, call_span));
            } else if let Some(s) = lit(i) {
                chain(Capability::NetHttp(url_exact(&s)), false, false);
            } else {
                chain(Capability::NetHttp("*".to_string()), false, true);
            }
        }
        Sink::NetWsArg(i) => {
            if delegated(i) {
                chain(Capability::NetDelegated, true, false);
            } else if mutated(i) {
                return Err(s201("net:ws", symbol, call_span));
            } else if let Some(s) = lit(i) {
                chain(Capability::NetWs(url_exact(&s)), false, false);
            } else {
                chain(Capability::NetWs("*".to_string()), false, true);
            }
        }
        Sink::NetConnectArg(h, p) => {
            if mutated(h) {
                return Err(s201("net:connect", symbol, call_span));
            } else if delegated(h) {
                chain(Capability::NetDelegated, true, false);
            } else if let Some(host) = lit(h) {
                let port_dynamic = dynamic(p);
                let cand = match port_lit(p) {
                    Some(port) => format!("net:connect:{host}:{port}"),
                    None => format!("net:connect:{host}"),
                };
                match <Capability as std::str::FromStr>::from_str(&cand) {
                    Ok(cap) => chain(cap, false, port_dynamic),
                    Err(_) => chain(Capability::NetConnect("*".to_string()), false, port_dynamic),
                }
            } else {
                chain(Capability::NetConnect("*".to_string()), false, true);
            }
        }
        Sink::NetListenArg(h, p) => {
            if mutated(h) {
                return Err(s201("net:listen", symbol, call_span));
            } else if delegated(h) {
                chain(Capability::NetDelegated, true, false);
            } else {
                let host_dynamic = dynamic(h);
                let port_dynamic = dynamic(p);
                let host = lit(h).unwrap_or_else(|| "*".to_string());
                let port = port_lit(p).unwrap_or_else(|| "*".to_string());
                let cand = format!("net:listen:{host}:{port}");
                match <Capability as std::str::FromStr>::from_str(&cand) {
                    Ok(cap) => chain(cap, false, host_dynamic || port_dynamic),
                    Err(_) => chain(Capability::NetListen("*:*".to_string()), false, host_dynamic || port_dynamic),
                }
            }
        }
        Sink::NetResolveArg(i) => {
            if mutated(i) {
                return Err(s201("net:resolve", symbol, call_span));
            } else {
                chain(Capability::NetResolve, false, false);
            }
        }
        Sink::Clock => {
            chain(Capability::Clock, false, false);
        }
        Sink::Random => {
            chain(Capability::Random, false, false);
        }
        Sink::SysExecArg(i) => {
            if mutated(i) {
                return Err(s201("process:spawn", symbol, call_span));
            } else if delegated(i) {
                chain(Capability::ProcessSpawn("*".to_string()), false, false);
            } else if let Some(s) = lit(i) {
                chain(Capability::ProcessSpawn(binary_name(&s)), false, false);
            } else {
                chain(Capability::ProcessSpawn("*".to_string()), false, true);
            }
        }
        Sink::EnvReadArg(i) => {
            // @std/fs reads RNX_TEST_SANDBOX itself to redirect relative paths under
            // `rnx test`; that read is compiler machinery, not user env access, so
            // it must not charge every fs caller an env grant. User code reading
            // the same variable outside @std/fs is still charged normally.
            let internal_sandbox_read = sink_file_is_std_fs
                && matches!(taints.get(i), Some(Taint::Literal(s)) if s == "RNX_TEST_SANDBOX");
            if internal_sandbox_read {
                // no charge
            } else if mutated(i) {
                return Err(s201("env:read", symbol, call_span));
            } else if let Some(s) = lit(i) {
                chain(Capability::EnvRead(s), false, false);
            } else {
                chain(Capability::EnvRead("*".to_string()), false, true);
            }
        }
        Sink::EnvDump => {
            chain(Capability::EnvRead("*".to_string()), false, false);
        }
        Sink::TermWrite => {
            chain(Capability::TermWrite, false, false);
        }
        Sink::TermRead => {
            chain(Capability::TermRead, false, false);
        }
        Sink::TermRaw => {
            chain(Capability::TermRaw, false, false);
        }
        Sink::TermReadWrite => {
            chain(Capability::TermRead, false, false);
            chain(Capability::TermWrite, false, false);
        }
    }
    Ok(())
}

fn enter_fn(
    an: &mut Analyzer,
    target_file: usize,
    name: &str,
    arg_taints: Vec<Taint>,
    nodes: &[CallTraceNode],
    stack: &mut Vec<(usize, String)>,
) -> Result<(), SecurityDiagnostic> {
    an.burn()?;
    let (params, body) = {
        let info = an.fn_info(target_file, name).expect("resolved");
        (info.params.clone(), info.body)
    };
    let mut env: Vec<(String, Taint)> = params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            (
                p.clone(),
                arg_taints.get(i).cloned().unwrap_or(Taint::Ambient),
            )
        })
        .collect();
    match body {
        FnBody::Block(b) => walk_block(an, target_file, b, &params, &mut env, nodes, stack),
        FnBody::Expr(e) => walk_expr(an, target_file, e, &params, &mut env, nodes, stack),
    }
}

fn enter_fn_memoized(
    an: &mut Analyzer,
    target_file: usize,
    name: &str,
    fn_id: Option<u32>,
    arg_taints: Vec<Taint>,
    nodes: &[CallTraceNode],
    stack: &mut Vec<(usize, String)>,
) -> Result<(), SecurityDiagnostic> {
    let Some(fn_id) = fn_id else {
        return enter_fn(an, target_file, name, arg_taints, nodes, stack);
    };
    let above_len = stack.len().saturating_sub(1);
    let key = (fn_id, arg_taints.clone());
    let cached = {
        let memo = an
            .memo
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        memo.get(&key).cloned()
    };
    if let Some(summary) = cached {
        // A summary can be replayed exactly when the ancestors that blocked
        // recursion during capture would block the same way now: the call
        // targets attempted in the subtree that were on the stack then must
        // be the ones on the stack now. Ancestors never attempted in the
        // subtree cannot affect the walk, so they must not invalidate reuse;
        // requiring them to be attempted forced full re-walks of recursive
        // descent visitors on the selfhosted driver graph.
        let mut valid = true;
        for item in summary.above.iter().filter(|i| summary.attempted.contains(*i)) {
            if !stack[..above_len].contains(item) {
                valid = false;
                break;
            }
        }
        if valid {
            for item in &stack[..above_len] {
                if summary.attempted.contains(item) && !summary.above.contains(item) {
                    valid = false;
                    break;
                }
            }
        }
        if valid {
            // Fuel bounds work performed. A replay re-records the captured
            // findings only, so charge per finding replayed, not the cost of
            // the original walk. Charging the walk cost made aggregate burns
            // scale with roots times subtree size and exhausted S501 on the
            // selfhosted driver graph despite working memoization.
            let replay_cost = 8 + summary.findings.len() as u64 * 8;
            if replay_cost > an.fuel {
                an.fuel = 0;
                return Err(SecurityDiagnostic::S501 {
                    fuel_limit: an.fuel_limit,
                });
            }
            an.fuel -= replay_cost;
            if !an.captures.is_empty() {
                let attempted = summary.attempted.clone();
                an.merge_attempted(&attempted);
            }
            for finding in &summary.findings {
                an.replay_finding(finding, nodes);
            }
            return Ok(());
        }
        return enter_fn(an, target_file, name, arg_taints, nodes, stack);
    }
    let above: BTreeSet<(usize, String)> = stack[..above_len].iter().cloned().collect();
    an.captures.push(CaptureFrame {
        nodes_len: nodes.len(),
        trace_len: an.trace.len(),
        findings: Vec::new(),
        attempted: BTreeSet::new(),
        valid: true,
    });
    let result = enter_fn(an, target_file, name, arg_taints, nodes, stack);
    let frame = an.captures.pop().expect("capture frame present");
    if result.is_ok() && frame.valid {
        let summary = Arc::new(MemoSummary {
            findings: frame.findings,
            attempted: frame.attempted.clone(),
            above,
        });
        let mut memo = an
            .memo
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        memo.insert(key, summary);
    }
    an.merge_attempted(&frame.attempted);
    result
}

fn walk_block(
    an: &mut Analyzer,
    f: usize,
    block: &Block,
    params: &[String],
    env: &mut Vec<(String, Taint)>,
    nodes: &[CallTraceNode],
    stack: &mut Vec<(usize, String)>,
) -> Result<(), SecurityDiagnostic> {
    for stmt in &block.stmts {
        an.burn()?;
        walk_stmt(an, f, stmt, params, env, nodes, stack)?;
    }
    Ok(())
}

fn bind_let(
    an: &mut Analyzer,
    f: usize,
    name: &str,
    value: &Spanned<Expr>,
    env: &mut Vec<(String, Taint)>,
    params: &[String],
) -> Result<(), SecurityDiagnostic> {
    let t = taint_of(an, f, value, env, params)?;
    if let Some(slot) = env.iter_mut().rev().find(|(k, _)| k == name) {
        slot.1 = t;
    } else {
        env.push((name.to_string(), t));
    }
    Ok(())
}

fn walk_stmt(
    an: &mut Analyzer,
    f: usize,
    stmt: &Spanned<Stmt>,
    params: &[String],
    env: &mut Vec<(String, Taint)>,
    nodes: &[CallTraceNode],
    stack: &mut Vec<(usize, String)>,
) -> Result<(), SecurityDiagnostic> {
    an.burn()?;
    match &stmt.node {
        Stmt::Var { name, value, .. } => {
            walk_expr(an, f, value, params, env, nodes, stack)?;
            bind_let(an, f, name, value, env, params)?;
        }
        Stmt::DestructureTuple { value, .. }
        | Stmt::DestructureRecord { value, .. }
        | Stmt::DestructureArray { value, .. } => {
            walk_expr(an, f, value, params, env, nodes, stack)?;
        }
        Stmt::Assign { target, value, .. } => {
            walk_expr(an, f, target, params, env, nodes, stack)?;
            walk_expr(an, f, value, params, env, nodes, stack)?;
            if let Expr::Ident(n) = &target.node {
                let t = match taint_of(an, f, value, env, params)? {
                    Taint::Param => Taint::Param,
                    Taint::Derived => Taint::Derived,
                    _ => Taint::Ambient,
                };
                if let Some(slot) = env.iter_mut().rev().find(|(k, _)| k.as_str() == &**n) {
                    slot.1 = t;
                } else {
                    env.push((n.to_string(), t));
                }
            }
        }
        Stmt::Expr(e) => {
            walk_expr(an, f, e, params, env, nodes, stack)?;
        }
        Stmt::If { cond, then, otherwise } => {
            match cond {
                IfCond::Expr(e) => walk_expr(an, f, e, params, env, nodes, stack)?,
                IfCond::Let { value, .. } => walk_expr(an, f, value, params, env, nodes, stack)?,
            }
            walk_block(an, f, then, params, env, nodes, stack)?;
            if let Some(e) = otherwise {
                match e {
                    Else::Block(b) => walk_block(an, f, b, params, env, nodes, stack)?,
                    Else::If(s) => walk_stmt(an, f, s, params, env, nodes, stack)?,
                }
            }
        }
        Stmt::For { iter, body, .. } => {
            walk_expr(an, f, iter, params, env, nodes, stack)?;
            walk_block(an, f, body, params, env, nodes, stack)?;
        }
        Stmt::While { cond, body } | Stmt::DoWhile { cond, body } => {
            walk_expr(an, f, cond, params, env, nodes, stack)?;
            walk_block(an, f, body, params, env, nodes, stack)?;
        }
        Stmt::Switch {
            scrutinee,
            cases,
            default,
        } => {
            walk_expr(an, f, scrutinee, params, env, nodes, stack)?;
            for c in cases {
                an.burn()?;
                if let Some(g) = &c.guard {
                    walk_expr(an, f, g, params, env, nodes, stack)?;
                }
                for s in &c.body {
                    an.burn()?;
                    walk_stmt(an, f, s, params, env, nodes, stack)?;
                }
            }
            if let Some(d) = default {
                for s in d {
                    an.burn()?;
                    walk_stmt(an, f, s, params, env, nodes, stack)?;
                }
            }
        }
        Stmt::Return(e) => {
            if let Some(e) = e {
                walk_expr(an, f, e, params, env, nodes, stack)?;
            }
        }
        Stmt::Assert(e) => {
            walk_expr(an, f, e, params, env, nodes, stack)?;
        }
        Stmt::Defer(b) => {
            walk_block(an, f, b, params, env, nodes, stack)?;
        }
        Stmt::Guard { value, otherwise, .. } => {
            walk_expr(an, f, value, params, env, nodes, stack)?;
            walk_block(an, f, otherwise, params, env, nodes, stack)?;
        }
        Stmt::Try { body, catch, finally } => {
            walk_block(an, f, body, params, env, nodes, stack)?;
            if let Some((_, b)) = catch {
                walk_block(an, f, b, params, env, nodes, stack)?;
            }
            if let Some(b) = finally {
                walk_block(an, f, b, params, env, nodes, stack)?;
            }
        }
        Stmt::Throw(e) => {
            if let Some(e) = e {
                walk_expr(an, f, e, params, env, nodes, stack)?;
            }
        }
        Stmt::UnsafeBlock(b) => {
            let node = an.node(f, "unsafe", stmt.span);
            an.record(f, Capability::RawPointers, false, false, {
                let mut full = nodes.to_vec();
                full.push(node);
                full
            }, stmt.span, RecordKind::Direct);
            walk_block(an, f, b, params, env, nodes, stack)?;
        }
        Stmt::ArenaBlock { arena, body } => {
            walk_expr(an, f, arena, params, env, nodes, stack)?;
            walk_block(an, f, body, params, env, nodes, stack)?;
        }
        Stmt::Slot { body, .. } => walk_block(an, f, body, params, env, nodes, stack)?,
        Stmt::Spread { value, .. } => walk_expr(an, f, value, params, env, nodes, stack)?,
        Stmt::Break | Stmt::Continue | Stmt::Fallthrough | Stmt::Pass | Stmt::Empty => {}
    }
    Ok(())
}

fn walk_expr(
    an: &mut Analyzer,
    f: usize,
    expr: &Spanned<Expr>,
    params: &[String],
    env: &mut Vec<(String, Taint)>,
    nodes: &[CallTraceNode],
    stack: &mut Vec<(usize, String)>,
) -> Result<(), SecurityDiagnostic> {
    an.burn()?;
    match &expr.node {
        Expr::RegexLit { .. } => an.burn()?,
        Expr::Markup(m) => {
            if let Some(callee) = &m.callee {
                walk_expr(an, f, callee, params, env, nodes, stack)?;
            }
            for attr in &m.attrs {
                if let Some(v) = &attr.value {
                    walk_expr(an, f, v, params, env, nodes, stack)?;
                }
            }
            for child in &m.children {
                match child {
                    MarkupChild::Expr(x) | MarkupChild::Element(x) => {
                        walk_expr(an, f, x, params, env, nodes, stack)?;
                    }
                    MarkupChild::Text { .. } => {}
                }
            }
        }
        Expr::Ident(n) if &**n == "Pointer" || &**n == "Address" => {
            let mut full = nodes.to_vec();
            full.push(an.node(f, n, expr.span));
            an.record(f, Capability::RawPointers, false, false, full, expr.span, RecordKind::Direct);
        }
        Expr::Member { base, .. } => {
            let mut dotted = an.scratch_pool.pop().unwrap_or_default();
            dotted.clear();
            if dotted_name_into(&base.node, &mut dotted)
                && (dotted == "Pointer" || dotted == "Address")
            {
                let mut full = nodes.to_vec();
                full.push(an.node(f, &dotted, base.span));
                an.record(f, Capability::RawPointers, false, false, full, base.span, RecordKind::Direct);
            }
            an.scratch_pool.push(dotted);
            walk_expr(an, f, base, params, env, nodes, stack)?;
        }
        Expr::Call { callee, args, .. } => {
            walk_expr(an, f, callee, params, env, nodes, stack)?;
            for a in args {
                an.burn()?;
                walk_expr(an, f, &a.value, params, env, nodes, stack)?;
            }
            let mut dotted = an.scratch_pool.pop().unwrap_or_default();
            dotted.clear();
            let mut scratch = an.scratch_pool.pop().unwrap_or_default();
            scratch.clear();
            if dotted_name_into(&callee.node, &mut dotted) {
                let called = visit_call(
                    an,
                    f,
                    &dotted,
                    expr.span,
                    args,
                    params,
                    env,
                    nodes,
                    stack,
                    &mut scratch,
                );
                an.scratch_pool.push(scratch);
                an.scratch_pool.push(dotted);
                called?;
            } else {
                an.scratch_pool.push(scratch);
                an.scratch_pool.push(dotted);
            }
        }
        Expr::New { args, .. } => {
            for a in args {
                an.burn()?;
                walk_expr(an, f, &a.value, params, env, nodes, stack)?;
            }
        }
        Expr::OptCall { base, args, .. } => {
            walk_expr(an, f, base, params, env, nodes, stack)?;
            for a in args {
                an.burn()?;
                walk_expr(an, f, &a.value, params, env, nodes, stack)?;
            }
        }
        Expr::Interp(parts) => {
            for p in parts {
                an.burn()?;
                if let InterpPart::Expr(e) = p {
                    walk_expr(an, f, e, params, env, nodes, stack)?;
                }
            }
        }
        Expr::Bytes(_) => {}
        Expr::Array(elems) => {
            for e in elems {
                an.burn()?;
                walk_expr(an, f, &e.expr, params, env, nodes, stack)?;
            }
        }
        Expr::Record(fields) => {
            for e in fields {
                an.burn()?;
                walk_expr(an, f, e.value(), params, env, nodes, stack)?;
            }
        }
        Expr::MapLiteral(entries) => {
            for e in entries {
                an.burn()?;
                walk_expr(an, f, e.value(), params, env, nodes, stack)?;
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            walk_expr(an, f, lhs, params, env, nodes, stack)?;
            walk_expr(an, f, rhs, params, env, nodes, stack)?;
        }
        Expr::Unary { op, rhs } => {
            if matches!(op, UnOp::AddrOf) {
                let mut full = nodes.to_vec();
                full.push(an.node(f, "addrof", expr.span));
                an.record(f, Capability::RawPointers, false, false, full, expr.span, RecordKind::Direct);
            }
            walk_expr(an, f, rhs, params, env, nodes, stack)?;
        }
        Expr::Postfix { expr: inner, .. } => {
            walk_expr(an, f, inner, params, env, nodes, stack)?;
        }
        Expr::Ternary {
            cond,
            then,
            otherwise,
        } => {
            walk_expr(an, f, cond, params, env, nodes, stack)?;
            walk_expr(an, f, then, params, env, nodes, stack)?;
            walk_expr(an, f, otherwise, params, env, nodes, stack)?;
        }
        Expr::Coalesce { lhs, rhs } => {
            walk_expr(an, f, lhs, params, env, nodes, stack)?;
            walk_expr(an, f, rhs, params, env, nodes, stack)?;
        }
        Expr::OptChain { base, .. } => {
            walk_expr(an, f, base, params, env, nodes, stack)?;
        }
        Expr::Range { lo, hi, .. } => {
            walk_expr(an, f, lo, params, env, nodes, stack)?;
            walk_expr(an, f, hi, params, env, nodes, stack)?;
        }
        Expr::Index { base, index } => {
            walk_expr(an, f, base, params, env, nodes, stack)?;
            walk_expr(an, f, index, params, env, nodes, stack)?;
        }
        Expr::Cast { expr: inner, .. } | Expr::Is { base: inner, .. } => {
            walk_expr(an, f, inner, params, env, nodes, stack)?;
        }
        Expr::Macro { name, args, .. } => {
            for a in args {
                an.burn()?;
                walk_expr(an, f, a, params, env, nodes, stack)?;
            }
            if let Some(cap) = macro_sink(name) {
                let mut full = nodes.to_vec();
                full.push(an.node(f, name, expr.span));
                an.record(f, cap, false, false, full, expr.span, RecordKind::Direct);
            }
        }
        Expr::Closure {
            params: cparams,
            body,
            ..
        } => {
            let mut cenv: Vec<(String, Taint)> = cparams
                .iter()
                .map(|p| (p.name.to_string(), Taint::Ambient))
                .collect();
            let cnames: Vec<String> = cparams.iter().map(|p| p.name.to_string()).collect();
            match body {
                FnBody::Block(b) => walk_block(an, f, b, &cnames, &mut cenv, nodes, stack)?,
                FnBody::Expr(e) => walk_expr(an, f, e, &cnames, &mut cenv, nodes, stack)?,
            }
        }
        Expr::UnsafeBlock(b) => {
            let node = an.node(f, "unsafe", expr.span);
            an.record(f, Capability::RawPointers, false, false, {
                let mut full = nodes.to_vec();
                full.push(node);
                full
            }, expr.span, RecordKind::Direct);
            walk_block(an, f, b, params, env, nodes, stack)?;
        }
        Expr::Await(inner) | Expr::Propagate(inner) => {
            walk_expr(an, f, inner, params, env, nodes, stack)?;
        }
        Expr::Tuple(elems) => {
            for e in elems {
                an.burn()?;
                walk_expr(an, f, e, params, env, nodes, stack)?;
            }
        }
        Expr::TupleGet { base, .. } => {
            walk_expr(an, f, base, params, env, nodes, stack)?;
        }
        Expr::Switch {
            scrutinee, cases, ..
        } => {
            walk_expr(an, f, scrutinee, params, env, nodes, stack)?;
            for c in cases {
                an.burn()?;
                if let Some(g) = &c.guard {
                    walk_expr(an, f, g, params, env, nodes, stack)?;
                }
                match &c.body {
                    SwitchExprBody::Expr(e) => walk_expr(an, f, e, params, env, nodes, stack)?,
                    SwitchExprBody::Block(b) => walk_block(an, f, b, params, env, nodes, stack)?,
                }
            }
        }
        Expr::Ident(_)
        | Expr::This
        | Expr::Super
        | Expr::Bool(_)
        | Expr::Null
        | Expr::Int(_)
        | Expr::UInt(_)
        | Expr::Float(_)
        | Expr::ImplicitMember(_) => {}
    }
    Ok(())
}

fn visit_call(
    an: &mut Analyzer,
    f: usize,
    dotted: &str,
    call_span: Span,
    args: &[CallArg],
    params: &[String],
    env: &mut Vec<(String, Taint)>,
    nodes: &[CallTraceNode],
    stack: &mut Vec<(usize, String)>,
    scratch: &mut String,
) -> Result<(), SecurityDiagnostic> {
    an.burn()?;
    match resolve_callee(an, f, dotted, scratch) {
        Callee::Runtime { sym, file } => {
            if let Some(decl) = crate::runtime::lookup(&sym) {
                let taints = arg_taints(an, f, args, env, params)?;
                for sink in decl.sinks {
                    classify_sink(an, file, *sink, call_span, args, &taints, nodes, &sym)?;
                }
            }
            return Ok(());
        }
        Callee::Local { file: tf, name: tname } => {
            if stack.iter().any(|(sf, sn)| *sf == tf && sn == &tname) {
                an.note_attempt(tf, &tname);
                return Ok(());
            }
            let fn_id = an.fn_info(tf, &tname).map(|info| info.id);
            let taints = arg_taints(an, f, args, env, params)?;
            an.note_attempt(tf, &tname);
            an.trace.push((f, tname.clone(), call_span));
            stack.push((tf, tname.clone()));
            let r = enter_fn_memoized(an, tf, &tname, fn_id, taints, nodes, stack);
            stack.pop();
            an.trace.pop();
            return r;
        }
        Callee::Native => return Ok(()),
        Callee::Sink => {}
    }
    if let Some(sink) = sink_for(dotted) {
        let taints = arg_taints(an, f, args, env, params)?;
        return classify_sink(an, f, sink, call_span, args, &taints, nodes, dotted);
    }
    let (target, fn_id) = match resolve_local(an, f, dotted) {
        Some((tf, info)) => ((tf, info.name.clone()), Some(info.id)),
        None => return Ok(()),
    };
    if stack.iter().any(|(sf, sn)| *sf == target.0 && sn == &target.1) {
        an.note_attempt(target.0, &target.1);
        return Ok(());
    }
    let taints = arg_taints(an, f, args, env, params)?;
    an.note_attempt(target.0, &target.1);
    an.trace.push((f, target.1.clone(), call_span));
    stack.push(target.clone());
    let r = enter_fn_memoized(an, target.0, &target.1, fn_id, taints, nodes, stack);
    stack.pop();
    an.trace.pop();
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn cap(s: &str) -> Capability {
        Capability::from_str(s).unwrap_or_else(|e| panic!("parse {s}: {e}"))
    }

    fn caps(src: &str) -> Vec<String> {
        let module =
            crate::parser::Parser::parse_module(src).unwrap_or_else(|e| panic!("parse: {e}"));
        let report = analyze(&module, src, "pkg.rnx").unwrap_or_else(|e| panic!("analyze: {e}"));
        let mut out: Vec<String> = report.capabilities.iter().map(|c| c.to_string()).collect();
        out.sort();
        out
    }

    #[test]
    fn grammar_mapping_12_1_fs_read_glob_to_exact_or_dir() {
        assert_eq!(cap("fs:read:/tmp/chain.txt").to_string(), "fs:read:/tmp/chain.txt");
        assert_eq!(cap("fs:read:/tmp/**").to_string(), "fs:read:/tmp/**");
        assert_eq!(cap("fs:read:*").to_string(), "fs:read:*");
        let err = Capability::from_str("fs:read:/tmp/*.txt").unwrap_err();
        assert!(err.contains("exact file"), "{err}");
        assert!(err.contains("/**"), "{err}");
    }

    #[test]
    fn grammar_mapping_12_1_fs_write_same_shape() {
        assert_eq!(cap("fs:write:/var/data/out.txt").to_string(), "fs:write:/var/data/out.txt");
        assert_eq!(cap("fs:write:/var/data/**").to_string(), "fs:write:/var/data/**");
        let err = Capability::from_str("fs:write:/var/*/out.txt").unwrap_err();
        assert!(err.contains("exact file"), "{err}");
    }

    #[test]
    fn grammar_mapping_12_1_fs_delegated_unchanged() {
        assert_eq!(cap("fs:delegated"), Capability::FsDelegated);
    }

    #[test]
    fn grammar_mapping_12_1_net_http_ws_unchanged() {
        assert_eq!(
            cap("net:http:https://discord.com/api/v10/*").to_string(),
            "net:http:https://discord.com/api/v10/*"
        );
        assert_eq!(
            cap("net:ws:wss://gateway.discord.gg/*").to_string(),
            "net:ws:wss://gateway.discord.gg/*"
        );
        assert_eq!(cap("net:http:*").to_string(), "net:http:*");
        let err = Capability::from_str("net:http:example.com").unwrap_err();
        assert!(err.contains("scheme://host"), "{err}");
    }

    #[test]
    fn grammar_mapping_12_1_net_delegated_unchanged() {
        assert_eq!(cap("net:delegated"), Capability::NetDelegated);
    }

    #[test]
    fn grammar_mapping_12_1_bare_net_rejected_with_hint() {
        let err = Capability::from_str("net").unwrap_err();
        assert!(err.contains("net:http:"), "{err}");
        assert!(err.contains("net:connect:"), "{err}");
    }

    #[test]
    fn grammar_mapping_12_1_sys_exec_to_process_spawn() {
        assert_eq!(cap("process:spawn:git").to_string(), "process:spawn:git");
        assert_eq!(cap("process:spawn:*").to_string(), "process:spawn:*");
        let err = Capability::from_str("sys:exec:git").unwrap_err();
        assert!(err.contains("process:spawn:git"), "{err}");
        let err = Capability::from_str("sys:exec").unwrap_err();
        assert!(err.contains("process:spawn:<binary>"), "{err}");
    }

    #[test]
    fn grammar_mapping_12_1_env_dump_dropped() {
        assert_eq!(cap("env:read:*"), Capability::EnvRead("*".to_string()));
        assert_eq!(cap("env:read:DISCORD_TOKEN").to_string(), "env:read:DISCORD_TOKEN");
        assert_eq!(cap("env:read:RNX_*").to_string(), "env:read:RNX_*");
        let err = Capability::from_str("env:dump").unwrap_err();
        assert!(err.contains("env:read:*"), "{err}");
    }

    #[test]
    fn grammar_mapping_12_1_term_unchanged() {
        assert_eq!(cap("term:read"), Capability::TermRead);
        assert_eq!(cap("term:write"), Capability::TermWrite);
        assert_eq!(cap("term:raw"), Capability::TermRaw);
    }

    #[test]
    fn grammar_mapping_12_1_unsafe_ffi_requires_library() {
        assert_eq!(cap("c-ffi:c").to_string(), "c-ffi:c");
        assert_eq!(cap("c-ffi:sqlite3").to_string(), "c-ffi:sqlite3");
        assert_eq!(cap("c-ffi:*").to_string(), "c-ffi:*");
        let err = Capability::from_str("unsafe:ffi").unwrap_err();
        assert!(err.contains("c-ffi:<library>"), "{err}");
        assert!(Capability::from_str("c-ffi:").is_err());
    }

    #[test]
    fn grammar_mapping_12_1_unsafe_raw_memory_to_raw_pointers() {
        assert_eq!(cap("raw-pointers"), Capability::RawPointers);
        let err = Capability::from_str("unsafe:raw_memory").unwrap_err();
        assert!(err.contains("raw-pointers"), "{err}");
    }

    #[test]
    fn grammar_mapping_12_2_new_kinds_parse() {
        assert_eq!(cap("clock"), Capability::Clock);
        assert_eq!(cap("random"), Capability::Random);
        assert_eq!(cap("native-host"), Capability::NativeHost);
        assert_eq!(cap("net:resolve"), Capability::NetResolve);
        assert_eq!(
            cap("net:connect:api.example.com:443").to_string(),
            "net:connect:api.example.com:443"
        );
        assert_eq!(cap("net:connect:*.example.com").to_string(), "net:connect:*.example.com");
        assert_eq!(cap("net:connect:*").to_string(), "net:connect:*");
        assert_eq!(
            cap("net:listen:127.0.0.1:8080").to_string(),
            "net:listen:127.0.0.1:8080"
        );
        assert!(Capability::from_str("net:listen:127.0.0.1").is_err());
        assert!(Capability::from_str("net:connect:https://example.com").is_err());
        assert!(Capability::from_str("net:connect:example.com:99999").is_err());
        assert!(Capability::from_str("net:connect:example.com:900-80").is_err());
    }

    #[test]
    fn grammar_rejects_mid_pattern_globs_and_dotdot() {
        for s in [
            "fs:read:/tmp/*/x.txt",
            "fs:read:/tmp/*",
            "fs:read:/t*p/x",
            "fs:read:/tmp/../etc/passwd",
            "fs:write:../out.txt",
        ] {
            assert!(Capability::from_str(s).is_err(), "{s}");
        }
    }

    #[test]
    fn grammar_rejects_bad_scopes() {
        for s in [
            "env:read:1BAD",
            "env:read:FOO*BAR",
            "env:read:",
            "process:spawn:/usr/bin/git",
            "process:spawn:",
            "clock:now",
            "random:seed",
            "raw-pointers:x",
            "native-host:x",
            "net:resolve:dns",
            "fs:delegated:/tmp",
            "c-ffi:",
            "c-ffi:a/b",
            "bogus:cap",
            "fs:read",
        ] {
            assert!(Capability::from_str(s).is_err(), "{s}");
        }
        let err = Capability::from_str("process:spawn:/usr/bin/git").unwrap_err();
        assert!(err.contains("basename"), "{err}");
    }

    #[test]
    fn grammar_round_trip_all_kinds() {
        for s in [
            "clock",
            "random",
            "fs:read:/tmp/chain.txt",
            "fs:read:/tmp/**",
            "fs:write:*",
            "fs:delegated",
            "net:http:https://discord.com/api/v10/channels",
            "net:ws:wss://gateway.discord.gg/*",
            "net:connect:api.example.com:80-443",
            "net:listen:*:8080",
            "net:resolve",
            "net:delegated",
            "env:read:RNX_*",
            "process:spawn:git*",
            "term:read",
            "term:write",
            "term:raw",
            "c-ffi:sqlite3",
            "raw-pointers",
            "native-host",
        ] {
            assert_eq!(cap(s).to_string(), s, "round trip {s}");
        }
    }

    #[test]
    fn coverage_matrix_fs_exact_and_dir() {
        let exact = cap("fs:read:/tmp/chain.txt");
        assert!(grant_covers(&exact, &exact));
        assert!(!grant_covers(&exact, &cap("fs:read:/tmp/other.txt")));
        let dir = cap("fs:read:/tmp/**");
        assert!(grant_covers(&dir, &exact));
        assert!(grant_covers(&dir, &cap("fs:read:/tmp/sub/deep.txt")));
        assert!(grant_covers(&dir, &cap("fs:read:/tmp/sub/**")));
        assert!(grant_covers(&dir, &dir));
        assert!(!grant_covers(&dir, &cap("fs:read:/var/data.txt")));
        assert!(!grant_covers(&cap("fs:read:/tmp/other.txt"), &exact));
        assert!(grant_covers(&cap("fs:read:*"), &exact));
        assert!(grant_covers(&cap("fs:read:*"), &dir));
        assert!(!grant_covers(&cap("fs:read:*"), &cap("fs:write:/tmp/chain.txt")));
        assert!(grant_covers(&cap("fs:write:/var/**"), &cap("fs:write:/var/data/out.txt")));
    }

    #[test]
    fn coverage_matrix_delegated_only_covers_delegated() {
        assert!(grant_covers(&cap("fs:delegated"), &cap("fs:delegated")));
        assert!(grant_covers(&cap("net:delegated"), &cap("net:delegated")));
        assert!(!grant_covers(&cap("fs:read:*"), &cap("fs:delegated")));
        assert!(!grant_covers(&cap("fs:delegated"), &cap("fs:read:/tmp/x.txt")));
        assert!(!grant_covers(&cap("net:http:*"), &cap("net:delegated")));
    }

    #[test]
    fn coverage_matrix_net_http_prefix_by_prefix() {
        let grant = cap("net:http:https://api.example.com/v1/*");
        assert!(grant_covers(&grant, &cap("net:http:https://api.example.com/v1/users")));
        assert!(grant_covers(&grant, &cap("net:http:https://api.example.com/v1/*")));
        assert!(!grant_covers(
            &grant,
            &cap("net:http:https://api.example.com/v2/users")
        ));
        let exact = cap("net:http:https://api.example.com/v1/users");
        assert!(grant_covers(&exact, &exact));
        assert!(!grant_covers(
            &exact,
            &cap("net:http:https://api.example.com/v1/groups")
        ));
        assert!(grant_covers(
            &cap("net:http:*"),
            &cap("net:http:https://anything.example/x")
        ));
        assert!(!grant_covers(&grant, &cap("net:ws:https://api.example.com/v1/users")));
    }

    #[test]
    fn coverage_matrix_host_patterns() {
        let suffix = cap("net:connect:*.example.com:443");
        assert!(grant_covers(&suffix, &cap("net:connect:sub.example.com:443")));
        assert!(grant_covers(
            &suffix,
            &cap("net:connect:deep.sub.example.com:443")
        ));
        assert!(!grant_covers(&suffix, &cap("net:connect:example.com:443")));
        assert!(!grant_covers(&suffix, &cap("net:connect:sub.example.com:80")));
        assert!(grant_covers(
            &cap("net:connect:api.example.com"),
            &cap("net:connect:api.example.com:8443")
        ));
        assert!(grant_covers(
            &cap("net:connect:api.example.com:8000-9000"),
            &cap("net:connect:api.example.com:8080")
        ));
        assert!(!grant_covers(
            &cap("net:connect:api.example.com:8000-9000"),
            &cap("net:connect:api.example.com:80")
        ));
        assert!(grant_covers(&cap("net:connect:*"), &cap("net:connect:host.test:22")));
        assert!(grant_covers(
            &cap("net:listen:127.0.0.1:8080"),
            &cap("net:listen:127.0.0.1:8080")
        ));
        assert!(!grant_covers(
            &cap("net:listen:127.0.0.1:8080"),
            &cap("net:connect:127.0.0.1:8080")
        ));
    }

    #[test]
    fn coverage_matrix_name_and_library_patterns() {
        assert!(grant_covers(&cap("env:read:RNX_*"), &cap("env:read:RNX_DEV")));
        assert!(!grant_covers(&cap("env:read:RNX_*"), &cap("env:read:PATH")));
        assert!(grant_covers(&cap("env:read:*"), &cap("env:read:PATH")));
        assert!(grant_covers(&cap("process:spawn:git*"), &cap("process:spawn:git-lfs")));
        assert!(!grant_covers(&cap("process:spawn:git"), &cap("process:spawn:git-lfs")));
        assert!(grant_covers(&cap("c-ffi:*"), &cap("c-ffi:sqlite3")));
        assert!(!grant_covers(&cap("c-ffi:c"), &cap("c-ffi:sqlite3")));
        assert!(grant_covers(&cap("c-ffi:c"), &cap("c-ffi:c")));
        assert!(grant_covers(&cap("clock"), &cap("clock")));
        assert!(!grant_covers(&cap("clock"), &cap("random")));
        assert!(grant_covers(&cap("raw-pointers"), &cap("raw-pointers")));
        assert!(!grant_covers(&cap("raw-pointers"), &cap("native-host")));
    }

    #[test]
    fn tier_matrix_per_design_6_3() {
        assert_eq!(cap("fs:delegated").tier(), CapabilityTier::Delegated);
        assert_eq!(cap("net:delegated").tier(), CapabilityTier::Delegated);
        assert_eq!(cap("fs:read:*").tier(), CapabilityTier::Hazard);
        assert_eq!(cap("fs:write:*").tier(), CapabilityTier::Hazard);
        assert_eq!(cap("net:http:*").tier(), CapabilityTier::Hazard);
        assert_eq!(cap("process:spawn:*").tier(), CapabilityTier::Hazard);
        assert_eq!(cap("process:spawn:git").tier(), CapabilityTier::Ambient);
        assert_eq!(cap("c-ffi:c").tier(), CapabilityTier::Hazard);
        assert_eq!(cap("c-ffi:*").tier(), CapabilityTier::Hazard);
        assert_eq!(cap("raw-pointers").tier(), CapabilityTier::Hazard);
        assert_eq!(cap("native-host").tier(), CapabilityTier::Hazard);
        assert_eq!(cap("net:listen:*:8080").tier(), CapabilityTier::Hazard);
        assert_eq!(cap("net:listen:127.0.0.1:8080").tier(), CapabilityTier::Ambient);
        assert_eq!(cap("env:read:*").tier(), CapabilityTier::Ambient);
        assert_eq!(cap("env:read:PATH").tier(), CapabilityTier::Ambient);
        assert_eq!(cap("term:raw").tier(), CapabilityTier::Ambient);
        assert_eq!(cap("clock").tier(), CapabilityTier::Ambient);
        assert_eq!(cap("fs:read:/tmp/x.txt").tier(), CapabilityTier::Ambient);
    }

    #[test]
    fn p3_exact_literal_fs_read_not_widened() {
        let src = "fn Main(): Int {\n    File.readText(\"/etc/passwd\");\n    return 0;\n}\n";
        let got = caps(src);
        assert_eq!(got, vec!["fs:read:/etc/passwd".to_string()], "{got:?}");
    }

    #[test]
    fn p3_exact_literal_fs_write_and_open_not_widened() {
        let src = "fn Main(): Int {\n    File.write(\"/var/data/out.txt\", \"x\");\n    File.open(\"/tmp/chain.txt\", FileMode.Read);\n    return 0;\n}\n";
        let got = caps(src);
        assert_eq!(
            got,
            vec![
                "fs:read:/tmp/chain.txt".to_string(),
                "fs:write:/var/data/out.txt".to_string()
            ],
            "{got:?}"
        );
    }

    #[test]
    fn p3_exact_literal_url_not_widened_to_parent() {
        let src = "fn Main(): Int {\n    fetch(\"https://discord.com/api/v10/channels\");\n    return 0;\n}\n";
        assert_eq!(
            caps(src),
            vec!["net:http:https://discord.com/api/v10/channels".to_string()]
        );
    }

    #[test]
    fn fs_literal_with_parent_dir_falls_back_to_wildcard() {
        let src = "fn Main(): Int {\n    File.readText(\"../secret.txt\");\n    File.write(\"../out.txt\", \"x\");\n    fs.readDir(\"../data\");\n    return 0;\n}\n";
        let got = caps(src);
        assert_eq!(got, vec!["fs:read:*".to_string(), "fs:write:*".to_string()], "{got:?}");
    }

    #[test]
    fn fs_read_dir_records_directory_scope() {
        let src = "fn Main(): Int {\n    fs.readDir(\"/var/data\");\n    return 0;\n}\n";
        assert_eq!(caps(src), vec!["fs:read:/var/data/**".to_string()]);
    }

    #[test]
    fn native_import_records_per_library_ffi() {
        let src = "import { fn puts(s: String): Int } from native \"c\"\nfn Main(): Int {\n    return puts(\"x\");\n}\n";
        assert_eq!(caps(src), vec!["c-ffi:c".to_string()]);
    }

    fn traces(src: &str) -> Vec<CallChain> {
        let module =
            crate::parser::Parser::parse_module(src).unwrap_or_else(|e| panic!("parse: {e}"));
        let report = analyze(&module, src, "pkg.rnx").unwrap_or_else(|e| panic!("analyze: {e}"));
        report.traces
    }

    #[test]
    fn b1_dynamic_fs_arg_records_wildcard_as_dynamic() {
        let src = "fn Main(): Int {\n    File.readText(unknownPath);\n    return 0;\n}\n";
        assert_eq!(caps(src), vec!["fs:read:*".to_string()]);
        let got = traces(src);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].is_dynamic);
        assert!(!got[0].is_delegated);
    }

    #[test]
    fn b1_literal_fs_arg_is_not_dynamic() {
        let src = "fn Main(): Int {\n    File.readText(\"/tmp/chain.txt\");\n    return 0;\n}\n";
        let got = traces(src);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].capability.to_string(), "fs:read:/tmp/chain.txt");
        assert!(!got[0].is_dynamic);
    }

    #[test]
    fn b1_param_fs_arg_is_delegated_not_dynamic() {
        let src = "fn read(path: String): Int {\n    File.readText(path);\n    return 0;\n}\n";
        let got = traces(src);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].capability.to_string(), "fs:delegated");
        assert!(got[0].is_delegated);
        assert!(!got[0].is_dynamic);
    }

    #[test]
    fn b1_mutated_fs_arg_still_reports_s201() {
        let src = "fn read(path: String): Int {\n    let p = path + \"/x\";\n    File.readText(p);\n    return 0;\n}\n";
        let module = crate::parser::Parser::parse_module(src).unwrap();
        let err = analyze(&module, src, "pkg.rnx").unwrap_err();
        assert!(err.to_string().contains("S201"), "{err}");
    }

    #[test]
    fn b1_dynamic_net_connect_host_records_dynamic_wildcard() {
        let src = "import { fn __rnx_net_connect_start(host: String, port: Int): Int } from runtime \"net\"\nfn Main(): Int {\n    return __rnx_net_connect_start(unknownHost, 443);\n}\n";
        assert_eq!(caps(src), vec!["net:connect:*".to_string()]);
        let got = traces(src);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].capability.to_string(), "net:connect:*");
        assert!(got[0].is_dynamic);
    }

    #[test]
    fn b1_dynamic_net_listen_port_records_dynamic_scope() {
        let src = "import { fn __rnx_net_listener_bind(host: String, port: Int): Int } from runtime \"net\"\nfn Main(): Int {\n    return __rnx_net_listener_bind(\"127.0.0.1\", unknownPort);\n}\n";
        assert_eq!(caps(src), vec!["net:listen:127.0.0.1:*".to_string()]);
        let got = traces(src);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].is_dynamic);
    }

    #[test]
    fn b1_literal_wildcard_fallback_is_not_dynamic() {
        let src = "import { fn __rnx_net_connect_start(host: String, port: Int): Int } from runtime \"net\"\nfn Main(): Int {\n    return __rnx_net_connect_start(\"example.com\", 0);\n}\n";
        assert_eq!(caps(src), vec!["net:connect:example.com".to_string()]);
        let got = traces(src);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(!got[0].is_dynamic);
    }

    #[test]
    fn b1_clock_and_env_dump_are_not_dynamic() {
        let clock = "import { fn __rnx_clock_mono(): Int } from runtime \"time\"\nfn Main(): Int {\n    return __rnx_clock_mono();\n}\n";
        assert_eq!(caps(clock), vec!["clock".to_string()]);
        let got = traces(clock);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(!got[0].is_dynamic);
        let env = "fn Main(): Int {\n    Env.all();\n    return 0;\n}\n";
        assert_eq!(caps(env), vec!["env:read:*".to_string()]);
        let got = traces(env);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(!got[0].is_dynamic);
    }

    #[test]
    fn b1_dynamic_env_read_records_dynamic_wildcard() {
        let src = "fn Main(): Int {\n    Env.get(unknownName);\n    return 0;\n}\n";
        assert_eq!(caps(src), vec!["env:read:*".to_string()]);
        let got = traces(src);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].is_dynamic);
    }

    fn spanned_expr(node: Expr) -> Spanned<Expr> {
        crate::ast::sp(node, Span { start: 0, end: 0 })
    }

    fn member_expr(base: Expr, field: &str) -> Expr {
        Expr::Member {
            base: Box::new(spanned_expr(base)),
            field: std::sync::Arc::<str>::from(field),
        }
    }

    #[test]
    fn dotted_name_into_deep_chain_appends_once_per_level() {
        let mut expr = Expr::Ident(std::sync::Arc::<str>::from("a"));
        for f in ["b", "c", "d", "e"] {
            expr = member_expr(expr, f);
        }
        let mut out = String::from("pre:");
        let mark = out.len();
        assert!(dotted_name_into(&expr, &mut out));
        assert_eq!(&out[mark..], "a.b.c.d.e");
        out.truncate(mark);
        assert_eq!(out, "pre:");
        let this_expr = member_expr(Expr::This, "run");
        assert!(dotted_name_into(&this_expr, &mut out));
        assert_eq!(&out[mark..], "this.run");
        out.truncate(mark);
        let super_expr = member_expr(Expr::Super, "run");
        assert!(dotted_name_into(&super_expr, &mut out));
        assert_eq!(&out[mark..], "super.run");
    }

    #[test]
    fn dotted_name_into_failure_truncates_to_entry_mark() {
        let mut out = String::from("pre:");
        let bad_base = member_expr(Expr::Int(7), "x");
        assert!(!dotted_name_into(&bad_base, &mut out));
        assert_eq!(out, "pre:");
        let call = Expr::Call {
            callee: Box::new(spanned_expr(Expr::Ident(std::sync::Arc::<str>::from("f")))),
            type_args: Vec::new(),
            args: Vec::new(),
            trailing: None,
        };
        let bad_tail = member_expr(member_expr(call, "mid"), "x");
        assert!(!dotted_name_into(&bad_tail, &mut out));
        assert_eq!(out, "pre:");
    }

    fn resolver_analyzer() -> Analyzer<'static> {
        let body: &'static FnBody = Box::leak(Box::new(FnBody::Block(Block { attrs: Vec::new(), stmts: Vec::new() })));
        let mut fns: BTreeMap<usize, BTreeMap<String, FnInfo<'static>>> = BTreeMap::new();
        for (idx, (file, name)) in [
            (0, "Holder.run"),
            (0, "Other.run"),
            (0, "plain"),
            (1, "Holder"),
            (1, "Holder.run"),
            (1, "direct"),
            (1, "helper"),
        ]
        .iter()
        .enumerate()
        {
            let file = *file;
            fns.entry(file).or_default().insert(
                name.to_string(),
                FnInfo {
                    id: idx as u32,
                    name: name.to_string(),
                    params: Vec::new(),
                    is_entry: false,
                    decl_span: Span { start: 0, end: 0 },
                    body,
                },
            );
        }
        let mut aliases0: BTreeMap<String, ImportTarget> = BTreeMap::new();
        aliases0.insert(
            "dep".to_string(),
            ImportTarget::Fn {
                file: 1,
                name: "Holder".to_string(),
            },
        );
        aliases0.insert(
            "rt".to_string(),
            ImportTarget::Runtime {
                sym: "__rnx_clock_mono".to_string(),
            },
        );
        let mut namespaces0: BTreeMap<String, usize> = BTreeMap::new();
        namespaces0.insert("ns".to_string(), 1);
        let mut an = Analyzer {
            files: Arc::new(vec![
                FileCtx {
                    display: "main.rnx".to_string(),
                    source: "",
                    line_starts: vec![0],
                    aliases: aliases0,
                    namespaces: namespaces0,
                    stars: vec![1],
                },
                FileCtx {
                    display: "dep.rnx".to_string(),
                    source: "",
                    line_starts: vec![0],
                    aliases: BTreeMap::new(),
                    namespaces: BTreeMap::new(),
                    stars: Vec::new(),
                },
            ]),
            fns: Arc::new(fns),
            order: Vec::new(),
            caps: BTreeSet::new(),
            traces: Vec::new(),
            trace_keys: Vec::new(),
            trace: Vec::new(),
            tail_index: Arc::new(BTreeMap::new()),
            seen_base: None,
            seen_trace: BTreeSet::new(),
            fuel: 0,
            fuel_limit: 0,
            next_fn_id: 7,
            memo: Arc::new(Mutex::new(BTreeMap::new())),
            captures: Vec::new(),
            scratch_pool: Vec::new(),
        };
        an.build_tail_index();
        an
    }

    #[test]
    fn resolve_local_borrowed_direct_and_tail_paths() {
        let an = resolver_analyzer();
        let (file, info) = resolve_local(&an, 0, "Holder.run").expect("direct");
        assert_eq!(file, 0);
        assert_eq!(info.name, "Holder.run");
        let (file, info) = resolve_local(&an, 0, "plain").expect("plain");
        assert_eq!(file, 0);
        assert_eq!(info.name, "plain");
        let (file, info) = resolve_local(&an, 0, "x.plain").expect("unique tail");
        assert_eq!(file, 0);
        assert_eq!(info.name, "plain");
        assert!(
            resolve_local(&an, 0, "anything.deep.run").is_none(),
            "ambiguous tail"
        );
        assert!(resolve_local(&an, 0, "missing").is_none());
        assert!(resolve_local(&an, 7, "plain").is_none());
    }

    #[test]
    fn resolve_callee_borrowed_paths_reuse_scratch() {
        let an = resolver_analyzer();
        let mut scratch = String::new();
        match resolve_callee(&an, 0, "dep.run", &mut scratch) {
            Callee::Local { file: 1, name } => assert_eq!(name, "Holder.run"),
            other => panic!("dep.run: {other:?}"),
        }
        assert_eq!(scratch, "Holder.run");
        assert!(matches!(
            resolve_callee(&an, 0, "dep.missing", &mut scratch),
            Callee::Sink
        ));
        assert_eq!(scratch, "Holder.missing");
        match resolve_callee(&an, 0, "dep", &mut scratch) {
            Callee::Local { file: 1, name } => assert_eq!(name, "Holder"),
            other => panic!("dep: {other:?}"),
        }
        match resolve_callee(&an, 0, "helper", &mut scratch) {
            Callee::Local { file: 1, name } => assert_eq!(name, "helper"),
            other => panic!("helper: {other:?}"),
        }
        match resolve_callee(&an, 0, "ns.direct", &mut scratch) {
            Callee::Local { file: 1, name } => assert_eq!(name, "direct"),
            other => panic!("ns.direct: {other:?}"),
        }
        assert!(matches!(
            resolve_callee(&an, 0, "ns.missing", &mut scratch),
            Callee::Sink
        ));
        match resolve_callee(&an, 0, "rt", &mut scratch) {
            Callee::Runtime { sym, file: 0 } => assert_eq!(sym, "__rnx_clock_mono"),
            other => panic!("rt: {other:?}"),
        }
        assert!(matches!(
            resolve_callee(&an, 0, "rt.extra", &mut scratch),
            Callee::Sink
        ));
        assert!(matches!(
            resolve_callee(&an, 0, "unknown.thing", &mut scratch),
            Callee::Sink
        ));
    }

    #[test]
    fn deep_dotted_tail_resolution_still_reaches_sink() {
        let src = "class Holder {\n    fn run(): Int {\n        File.readText(\"/tmp/tail.txt\");\n        return 0;\n    }\n}\nfn Main(): Int {\n    anything.deep.run();\n    return 0;\n}\n";
        assert_eq!(caps(src), vec!["fs:read:/tmp/tail.txt".to_string()]);
    }

    #[test]
    fn deep_member_pointer_base_still_records_raw_pointers() {
        let src = "fn Main(): Int {\n    Pointer.foo.bar();\n    return 0;\n}\n";
        assert_eq!(caps(src), vec!["raw-pointers".to_string()]);
    }

    #[test]
    fn grant_index_matches_linear_grant_covers() {
        let grant_strs = [
            "clock",
            "fs:read:/tmp/**",
            "fs:read:/tmp/sub/**",
            "fs:read:/tmp/sub/exact.txt",
            "fs:read:/var/data.txt",
            "fs:write:/var/**",
            "fs:delegated",
            "net:http:https://api.example.com/v1/*",
            "net:http:https://exact.example.com/a/b",
            "net:ws:wss://gateway.example.com/*",
            "net:connect:*.example.com:443",
            "net:connect:example.com:80-90",
            "net:connect:host.test:22",
            "net:listen:127.0.0.1:8080",
            "net:listen:*:9000-9010",
            "net:delegated",
            "env:read:RNX_*",
            "env:read:PATH",
            "process:spawn:git*",
            "process:spawn:make",
            "c-ffi:sqlite3",
            "term:write",
            "raw-pointers",
        ];
        let req_strs = [
            "clock",
            "random",
            "fs:read:/tmp/x.txt",
            "fs:read:/tmp/sub/deep.txt",
            "fs:read:/tmp/sub/**",
            "fs:read:/tmp/sub",
            "fs:read:/tmp/sub2/x.txt",
            "fs:read:/var/data.txt",
            "fs:read:/other.txt",
            "fs:read:relative.txt",
            "fs:write:/var/out.txt",
            "fs:write:/anywhere.txt",
            "fs:delegated",
            "net:http:https://api.example.com/v1/users",
            "net:http:https://API.EXAMPLE.COM/v1/users",
            "net:http:https://api.example.com/v1",
            "net:http:https://exact.example.com/a/b",
            "net:http:https://EXACT.example.com/A/B",
            "net:http:https://other.example.com/",
            "net:ws:wss://gateway.example.com/socket",
            "net:ws:https://gateway.example.com/socket",
            "net:connect:sub.example.com:443",
            "net:connect:a.b.example.com:443",
            "net:connect:example.com:443",
            "net:connect:example.com:85",
            "net:connect:example.com:80-90",
            "net:connect:example.com:9999",
            "net:connect:HOST.test:22",
            "net:listen:127.0.0.1:8080",
            "net:listen:127.0.0.1:8081",
            "net:listen:0.0.0.0:9005",
            "net:delegated",
            "env:read:RNX_DEV",
            "env:read:RNX_",
            "env:read:PATH",
            "env:read:HOME",
            "process:spawn:git-lfs",
            "process:spawn:git",
            "process:spawn:make",
            "process:spawn:cmake",
            "c-ffi:sqlite3",
            "c-ffi:zlib",
            "term:write",
            "term:read",
            "raw-pointers",
            "native-host",
        ];
        let grants: BTreeSet<Capability> = grant_strs.iter().map(|s| cap(s)).collect();
        let index = GrantIndex::new(&grants);
        for req_s in req_strs {
            let req = cap(req_s);
            let linear = grants.iter().any(|g| grant_covers(g, &req));
            assert_eq!(index.covers(&req), linear, "req {req_s}");
        }
        for universal in [
            "fs:read:*",
            "fs:read:/**",
            "fs:write:*",
            "net:http:*",
            "net:ws:*",
            "net:connect:*",
            "env:read:*",
            "process:spawn:*",
            "c-ffi:*",
        ] {
            let grants: BTreeSet<Capability> = BTreeSet::from([cap(universal)]);
            let index = GrantIndex::new(&grants);
            for req_s in req_strs {
                let req = cap(req_s);
                let linear = grants.iter().any(|g| grant_covers(g, &req));
                assert_eq!(index.covers(&req), linear, "universal {universal} req {req_s}");
            }
        }
    }

    fn parse_graph(files: &[(&str, &str)]) -> Vec<(std::path::PathBuf, Module, String)> {
        files
            .iter()
            .map(|(path, src)| {
                let module = crate::parser::Parser::parse_module(src)
                    .unwrap_or_else(|e| panic!("parse {path}: {e}"));
                (std::path::PathBuf::from(path), module, src.to_string())
            })
            .collect()
    }

    #[test]
    fn analyze_file_graph_multi_file_deterministic_and_fuel_boundary() {
        let owned = parse_graph(&[
            (
                "pkg/a.rnx",
                "export fn entryA(): Int {\n    File.readText(\"/tmp/a.txt\");\n    return 0;\n}\n",
            ),
            (
                "pkg/b.rnx",
                "export fn entryB(): Int {\n    File.readText(\"/tmp/b.txt\");\n    return 0;\n}\nfn helperB(): Int {\n    Env.get(\"HOME\");\n    return 0;\n}\n",
            ),
            (
                "pkg/c.rnx",
                "File.readText(\"/tmp/top.txt\");\nexport fn entryC(): Int {\n    helperB();\n    return 0;\n}\n",
            ),
        ]);
        let inputs: Vec<GraphInput> = owned
            .iter()
            .map(|(path, module, src)| GraphInput {
                path: path.clone(),
                module,
                source: src.as_str(),
            })
            .collect();
        let full = analyze_file_graph(&inputs, DEFAULT_FUEL).unwrap();
        let again = analyze_file_graph(&inputs, DEFAULT_FUEL).unwrap();
        assert_eq!(format!("{full:?}"), format!("{again:?}"));
        let mut cap_strs: Vec<String> = full.capabilities.iter().map(|c| c.to_string()).collect();
        cap_strs.sort();
        assert_eq!(
            cap_strs,
            vec![
                "env:read:HOME".to_string(),
                "fs:read:/tmp/a.txt".to_string(),
                "fs:read:/tmp/b.txt".to_string(),
                "fs:read:/tmp/top.txt".to_string(),
            ]
        );
        let mut first_ok = None;
        for fuel in 1..20000u64 {
            match analyze_file_graph(&inputs, fuel) {
                Ok(report) => {
                    assert_eq!(format!("{report:?}"), format!("{full:?}"), "fuel {fuel}");
                    first_ok = Some(fuel);
                    break;
                }
                Err(SecurityDiagnostic::S501 { .. }) => {}
                Err(other) => panic!("fuel {fuel}: unexpected {other}"),
            }
        }
        let first_ok = first_ok.expect("some fuel succeeds");
        let above = analyze_file_graph(&inputs, first_ok + 7).unwrap();
        assert_eq!(format!("{above:?}"), format!("{full:?}"));
    }

    #[test]
    fn analyze_file_graph_error_precedence_follows_file_order() {
        let fs_src = "fn readA(path: String): Int {\n    let p = path + \"/x\";\n    File.readText(p);\n    return 0;\n}\n";
        let env_src = "fn readB(name: String): Int {\n    let n = name + \"x\";\n    Env.get(n);\n    return 0;\n}\n";
        let owned = parse_graph(&[("pkg/a.rnx", fs_src), ("pkg/b.rnx", env_src)]);
        let inputs: Vec<GraphInput> = owned
            .iter()
            .map(|(path, module, src)| GraphInput {
                path: path.clone(),
                module,
                source: src.as_str(),
            })
            .collect();
        let err = analyze_file_graph(&inputs, DEFAULT_FUEL).unwrap_err();
        assert!(err.to_string().contains("S201"), "{err}");
        assert!(err.to_string().contains("fs:read"), "first file wins: {err}");

        let owned_rev = parse_graph(&[("pkg/b.rnx", env_src), ("pkg/a.rnx", fs_src)]);
        let inputs_rev: Vec<GraphInput> = owned_rev
            .iter()
            .map(|(path, module, src)| GraphInput {
                path: path.clone(),
                module,
                source: src.as_str(),
            })
            .collect();
        let err = analyze_file_graph(&inputs_rev, DEFAULT_FUEL).unwrap_err();
        assert!(err.to_string().contains("env:read"), "reversed order wins: {err}");
    }

    #[test]
    fn perf_probe_grant_index_and_multifile_graph() {
        let mut grant_strs: Vec<String> = Vec::new();
        for i in 0..120 {
            grant_strs.push(format!("fs:read:/tmp/d{i}/**"));
            grant_strs.push(format!("env:read:VAR_{i}_*"));
            grant_strs.push(format!("net:http:https://h{i}.example.com/v1/*"));
            grant_strs.push(format!("net:connect:*.h{i}.example.com:443"));
        }
        let grants: BTreeSet<Capability> =
            grant_strs.iter().map(|s| cap(s)).collect();
        let mut reqs: Vec<Capability> = Vec::new();
        for i in 0..120 {
            reqs.push(cap(&format!("fs:read:/tmp/d{i}/deep/file.txt")));
            reqs.push(cap(&format!("env:read:VAR_{i}_VALUE")));
            reqs.push(cap(&format!("net:http:https://h{i}.example.com/v1/items")));
            reqs.push(cap(&format!("net:connect:sub.h{i}.example.com:443")));
            reqs.push(cap(&format!("fs:read:/nowhere/{i}.txt")));
        }
        let index = GrantIndex::new(&grants);
        for req in &reqs {
            assert_eq!(
                index.covers(req),
                grants.iter().any(|g| grant_covers(g, req)),
                "req {req}"
            );
        }
        let start = std::time::Instant::now();
        let mut hits = 0usize;
        for _ in 0..20 {
            for req in &reqs {
                if grants.iter().any(|g| grant_covers(g, req)) {
                    hits += 1;
                }
            }
        }
        let linear = start.elapsed();
        let start = std::time::Instant::now();
        let mut hits_indexed = 0usize;
        for _ in 0..20 {
            for req in &reqs {
                if index.covers(req) {
                    hits_indexed += 1;
                }
            }
        }
        let indexed = start.elapsed();
        assert_eq!(hits, hits_indexed);
        eprintln!("perf_probe grants: linear {linear:?} indexed {indexed:?} hits {hits}");

        let mut owned: Vec<(std::path::PathBuf, Module, String)> = Vec::new();
        for i in 0..40 {
            let mut src = String::new();
            for j in 0..6 {
                src.push_str(&format!(
                    "export fn f{i}_{j}(): Int {{\n    File.readText(\"/tmp/probe/{i}/{j}.txt\");\n    return helper{i}();\n}}\n"
                ));
            }
            src.push_str(&format!(
                "fn helper{i}(): Int {{\n    Env.get(\"VAR_{i}\");\n    return 0;\n}}\n"
            ));
            let module = crate::parser::Parser::parse_module(&src).unwrap();
            owned.push((
                std::path::PathBuf::from(format!("pkg/f{i}.rnx")),
                module,
                src,
            ));
        }
        let inputs: Vec<GraphInput> = owned
            .iter()
            .map(|(path, module, src)| GraphInput {
                path: path.clone(),
                module,
                source: src.as_str(),
            })
            .collect();
        let start = std::time::Instant::now();
        let mut report = None;
        for _ in 0..5 {
            report = Some(analyze_file_graph(&inputs, DEFAULT_FUEL).unwrap());
        }
        let elapsed = start.elapsed();
        let report = report.unwrap();
        assert_eq!(report.capabilities.len(), 280);
        eprintln!(
            "perf_probe analyze_file_graph 40 files x5: {elapsed:?} ({}ms/run)",
            elapsed.as_millis() / 5
        );
    }

    #[test]
    fn memo_repeated_wrapper_calls_keep_literal_and_dynamic_caps() {
        let src = "private fn read(path: String): Int {\n    File.readText(path);\n    return 0;\n}\nfn Main(): Int {\n    read(\"/tmp/a.txt\");\n    read(\"/tmp/b.txt\");\n    read(\"/tmp/a.txt\");\n    read(unknownPath);\n    return 0;\n}\n";
        assert_eq!(
            caps(src),
            vec![
                "fs:read:*".to_string(),
                "fs:read:/tmp/a.txt".to_string(),
                "fs:read:/tmp/b.txt".to_string()
            ]
        );
        let got = traces(src);
        let a_traces: Vec<&CallChain> = got
            .iter()
            .filter(|t| t.capability.to_string() == "fs:read:/tmp/a.txt")
            .collect();
        assert_eq!(a_traces.len(), 1, "{got:?}");
        let symbols: Vec<&str> = a_traces[0].nodes.iter().map(|n| n.symbol.as_str()).collect();
        assert_eq!(symbols, vec!["Main", "read", "File.readText"], "{got:?}");
        let b_traces: Vec<&CallChain> = got
            .iter()
            .filter(|t| t.capability.to_string() == "fs:read:/tmp/b.txt")
            .collect();
        assert_eq!(b_traces.len(), 1, "{got:?}");
        let dynamic = got
            .iter()
            .find(|t| t.capability.to_string() == "fs:read:*")
            .expect("dynamic trace");
        assert!(dynamic.is_dynamic);
    }

    #[test]
    fn memo_distinguishes_delegated_param_from_literal() {
        let delegated_src = "fn read(path: String): Int {\n    File.readText(path);\n    return 0;\n}\n";
        assert_eq!(caps(delegated_src), vec!["fs:delegated".to_string()]);
    }

    #[test]
    fn memo_mutated_param_still_reports_s201_after_literal_call() {
        let src = "private fn read(path: String): Int {\n    let p = path + \"/x\";\n    File.readText(p);\n    return 0;\n}\nfn Main(p: String): Int {\n    read(\"/tmp/lit.txt\");\n    read(p);\n    return 0;\n}\n";
        let module =
            crate::parser::Parser::parse_module(src).unwrap_or_else(|e| panic!("parse: {e}"));
        let err = analyze(&module, src, "pkg.rnx").unwrap_err();
        assert!(err.to_string().contains("S201"), "{err}");
    }

    #[test]
    fn memo_self_and_mutual_recursion_terminate_with_caps() {
        let self_src = "private fn f(path: String, n: Int): Int {\n    File.readText(path);\n    return f(path, n);\n}\nfn Main(): Int {\n    f(\"/tmp/one.txt\", 1);\n    f(\"/tmp/two.txt\", 2);\n    f(\"/tmp/one.txt\", 3);\n    return 0;\n}\n";
        assert_eq!(
            caps(self_src),
            vec![
                "fs:read:/tmp/one.txt".to_string(),
                "fs:read:/tmp/two.txt".to_string()
            ]
        );
        let mutual_src = "private fn a(): Int {\n    File.readText(\"/tmp/a.txt\");\n    b();\n    return 0;\n}\nprivate fn b(): Int {\n    File.readText(\"/tmp/b.txt\");\n    a();\n    return 0;\n}\nfn Main(): Int {\n    a();\n    b();\n    return 0;\n}\n";
        assert_eq!(
            caps(mutual_src),
            vec![
                "fs:read:/tmp/a.txt".to_string(),
                "fs:read:/tmp/b.txt".to_string()
            ]
        );
    }

    #[test]
    fn memo_recursion_blocked_summary_not_reused_without_ancestor() {
        let src = "private fn a(p: String): Int {\n    File.readText(p);\n    b();\n    return 0;\n}\nprivate fn b(): Int {\n    File.readText(\"/tmp/b.txt\");\n    a(\"/tmp/b-a.txt\");\n    return 0;\n}\nfn Main(): Int {\n    a(\"/tmp/main-a.txt\");\n    b();\n    return 0;\n}\n";
        assert_eq!(
            caps(src),
            vec![
                "fs:read:/tmp/b-a.txt".to_string(),
                "fs:read:/tmp/b.txt".to_string(),
                "fs:read:/tmp/main-a.txt".to_string()
            ]
        );
    }

    #[test]
    fn memo_member_tail_calls_and_direct_unsafe_records() {
        let member_src = "class Holder {\n    fn run(): Int {\n        File.readText(\"/tmp/m.txt\");\n        return 0;\n    }\n}\nfn Main(): Int {\n    anything.deep.run();\n    anything.deep.run();\n    return 0;\n}\n";
        assert_eq!(caps(member_src), vec!["fs:read:/tmp/m.txt".to_string()]);
        let unsafe_src = "private fn touch(): Int {\n    unsafe {\n        return 1;\n    }\n}\nfn Main(): Int {\n    touch();\n    touch();\n    return 0;\n}\n";
        assert_eq!(caps(unsafe_src), vec!["raw-pointers".to_string()]);
        let got = traces(unsafe_src);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].nodes.last().map(|n| n.symbol.as_str()), Some("unsafe"));
    }

    #[test]
    fn memo_replay_is_charged_by_findings_not_walk_cost() {
        let mut src = String::from("fn sinkH(p: String): Int {\n    File.readText(p);\n");
        for i in 0..300 {
            src.push_str(&format!("    let pad{i} = {i};\n"));
        }
        src.push_str("    return 0;\n}\n");
        for i in 0..200 {
            src.push_str(&format!(
                "fn caller{i}(p: String): Int {{\n    return sinkH(p) + sinkH(p);\n}}\n"
            ));
        }
        let module =
            crate::parser::Parser::parse_module(&src).unwrap_or_else(|e| panic!("parse: {e}"));
        let report = analyze_with_fuel(&module, &src, "pkg.rnx", 100_000)
            .unwrap_or_else(|e| panic!("analysis failed: {e}"));
        assert_eq!(report.capabilities, vec![Capability::FsDelegated]);
    }

    #[test]
    fn memo_doubling_chain_stays_complete() {
        let mut src = String::new();
        src.push_str("private fn leaf(): Int {\n    File.readText(\"/tmp/leaf.txt\");\n    return 0;\n}\n");
        for i in 0..10 {
            src.push_str(&format!(
                "private fn level{i}(): Int {{\n    level{}();\n    level{}();\n    return 0;\n}}\n",
                i + 1,
                i + 1
            ));
        }
        src.push_str("private fn level10(): Int {\n    leaf();\n    leaf();\n    return 0;\n}\n");
        src.push_str("fn Main(): Int {\n    level0();\n    level0();\n    return 0;\n}\n");
        assert_eq!(caps(&src), vec!["fs:read:/tmp/leaf.txt".to_string()]);
    }

    #[test]
    fn memo_summary_reused_under_different_non_attempted_ancestors() {
        let mut src = String::from("private fn big(p: String): Int {\n    File.readText(p);\n");
        for i in 0..400 {
            src.push_str(&format!("    let pad{i} = {i};\n"));
        }
        src.push_str("    return 0;\n}\n");
        for i in 0..100 {
            src.push_str(&format!("private fn w{i}(p: String): Int {{\n    return big(p);\n}}\n"));
        }
        src.push_str("fn Main(p: String): Int {\n");
        for i in 0..100 {
            src.push_str(&format!("    w{i}(p);\n"));
        }
        src.push_str("    return 0;\n}\n");
        let module =
            crate::parser::Parser::parse_module(&src).unwrap_or_else(|e| panic!("parse: {e}"));
        let report = analyze_with_fuel(&module, &src, "pkg.rnx", 100_000)
            .unwrap_or_else(|e| panic!("analysis failed: {e}"));
        assert_eq!(report.capabilities, vec![Capability::FsDelegated]);
    }

    #[test]
    fn memo_summaries_do_not_multiply_duplicate_findings() {
        let mut src = String::from(
            "private fn leaf(): Int {\n    File.readText(\"/tmp/leaf.txt\");\n    return 0;\n}\n",
        );
        for i in (0..17).rev() {
            src.push_str(&format!(
                "private fn level{i}(): Int {{\n    level{}();\n    level{}();\n    level{}();\n    return 0;\n}}\n",
                i + 1,
                i + 1,
                i + 1
            ));
        }
        src.push_str("private fn level17(): Int {\n    leaf();\n    leaf();\n    leaf();\n    return 0;\n}\n");
        src.push_str("fn Main(): Int {\n    level0();\n    level0();\n    return 0;\n}\n");
        let module =
            crate::parser::Parser::parse_module(&src).unwrap_or_else(|e| panic!("parse: {e}"));
        let report = analyze_with_fuel(&module, &src, "pkg.rnx", 50_000)
            .unwrap_or_else(|e| panic!("analysis failed: {e}"));
        assert_eq!(report.capabilities, vec![Capability::FsRead("/tmp/leaf.txt".to_string())]);
    }
}
