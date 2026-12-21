#!/usr/bin/env python3
import json, os, subprocess, sys

ROOT = "/home/ren/coding/Rasmalai/rasmalai_github"
DIAG = ROOT + "/compiler/selfhost/diagnostics"
ORACLE = "/tmp/opencode/oracle"

def rust_escape(s):
    out = []
    for ch in s:
        cp = ord(ch)
        if ch == '"': out.append('\\"')
        elif ch == '\\': out.append('\\\\')
        elif ch == '\n': out.append('\\n')
        elif ch == '\r': out.append('\\r')
        elif ch == '\t': out.append('\\t')
        elif cp < 0x20 or cp == 0x7f: out.append('\\u{%x}' % cp)
        else: out.append(ch)
    return '"' + ''.join(out) + '"'

def rnx_escape(s):
    out = []
    for idx, ch in enumerate(s):
        cp = ord(ch)
        if ch == '"': out.append('\\"')
        elif ch == '\\': out.append('\\\\')
        elif ch == '\n': out.append('\\n')
        elif ch == '\t': out.append('\\t')
        elif ch == '\r': out.append('\\u{d}')
        elif ch == '{': out.append('\\{')
        elif ch == '$' and idx + 1 < len(s) and s[idx+1] == '{': out.append('\\u{24}')
        elif cp < 0x20 or cp == 0x7f: out.append('\\u{%x}' % cp)
        else: out.append(ch)
    return '"' + ''.join(out) + '"'

def opt_str(v):
    return None if v is None else v

# Case: name, theme('plain'|'rich'|'ansi'), hook dict
# hook: title, location, context[(n,text)], pointer_line, pointer_col, got, expected, footer, footer2, trace[frame], omitted
# frame: origin('Rnx'|'Native'), name, file, line, col
def H(title, location=None, context=(), pointer_line=0, pointer_col=0, got=None, expected=None, footer=None, footer2=None, trace=(), omitted=0):
    return dict(title=title, location=location, context=list(context), pointer_line=pointer_line,
                pointer_col=pointer_col, got=got, expected=expected, footer=footer, footer2=footer2,
                trace=list(trace), omitted=omitted)

def F(origin, name, file=None, line=None, col=None):
    return dict(origin=origin, name=name, file=file, line=line, col=col)

SAMPLE = H("error[E042]: type mismatch in variable assignment", "src/miner.rnx:18:24",
    [(17, "fn calculateRate(base: Float): Float {"), (18, "    let rate: Float = 42;"), (19, "    return base * rate;")],
    18, 22, "Int", "Float", "fix: append '.0' to form a Float literal ('42.0')", None, [], 0)
TRACED = dict(SAMPLE)
TRACED = H(SAMPLE['title'], SAMPLE['location'], SAMPLE['context'], 18, 22, "Int", "Float", None, None,
    [F('Rnx', 'leaf', 'src/main.rnx', 2, 12), F('Native', 'rnx_fatal_span')], 0)

CASES = [
    ("sample_plain", "plain", SAMPLE),
    ("sample_rich", "rich", SAMPLE),
    ("sample_ansi256", "ansi", SAMPLE),
    ("traced_plain", "plain", TRACED),
    ("traced_rich", "rich", TRACED),
    ("traced_ansi256", "ansi", TRACED),
    ("minimal_title_only", "plain", H("warning[W201]: unrecognized field")),
    ("location_only_no_context", "plain", H("error[E108]: something broke", "a/b.rnx:3:7")),
    ("context_no_location_pointer_missing", "plain",
        H("error[E108]: elsewhere", None, [(1, "let a = 1;"), (2, "let b = 2;")], 99, 4)),
    ("got_only", "plain",
        H("error[E304]: return mismatch", "src/f.rnx:9:5", [(9, "    return \"x\";")], 9, 11, "String", None, None, None)),
    ("expected_only", "plain",
        H("error[E304]: return mismatch", "src/f.rnx:9:5", [(9, "    return \"x\";")], 9, 11, None, "Int", None, None)),
    ("got_expected_no_footer", "plain",
        H("error[E042]: mismatch", "src/f.rnx:9:5", [(9, "    return \"x\";")], 9, 11, "String", "Int", None, None)),
    ("both_footers", "plain",
        H("error[E108]: broken", "f.rnx:1:1", [(1, "let x = ;")], 1, 8, None, None, "note: extra detail", "fix: do the other thing")),
    ("both_footers_rich", "rich",
        H("error[E108]: broken", "f.rnx:1:1", [(1, "let x = ;")], 1, 8, None, None, "note: extra detail", "fix: do the other thing")),
    ("trace_with_footer", "plain",
        H("fatal: boom", "src/main.rnx:4:12", [(4, "    return boom()")], 4, 12, None, None, "note: it broke", None,
          [F('Rnx', 'leaf', 'src/main.rnx', 4, 12), F('Native', 'probe::boom')], 0)),
    ("trace_one_frame_omitted", "plain",
        H("fatal: boom", None, [], 0, 0, None, None, None, None, [F('Rnx', 'leaf')], 3)),
    ("trace_many_omitted_no_footer", "plain",
        H("fatal: boom", None, [], 0, 0, None, None, None, None,
          [F('Rnx', 'a'), F('Rnx', 'b'), F('Native', 'c')], 12)),
    ("trace_file_only_frame", "plain",
        H("fatal: boom", None, [], 0, 0, None, None, None, None, [F('Rnx', 'leaf', 'src/only.rnx')], 0)),
    ("trace_file_line_only_frame", "plain",
        H("fatal: boom", None, [], 0, 0, None, None, None, None, [F('Rnx', 'leaf', 'src/only.rnx', 7, None)], 0)),
    ("trace_native_file_frame", "ansi",
        H("fatal: boom", None, [], 0, 0, None, None, None, None,
          [F('Native', '0: rnx_fatal_span', 'src/lib.rs', 10, 3)], 0)),
    ("tab_in_context", "plain",
        H("error[E303]: undefined variable `x`", "t.rnx:2:6", [(1, "fn f() {"), (2, "\tlet y = x;"), (3, "}")], 2, 5, None, None, "note: declare x", None)),
    ("wide_gutter", "plain",
        H("warning[W201]: field", "big.rnx:101:3", [(100, "aaa"), (101, "bbb"), (102, "ccc")], 101, 1, None, None, None, None)),
    ("pointer_at_col_zero", "plain",
        H("error[E108]: start", "s.rnx:1:1", [(1, "for (;;) {")], 1, 0, None, None, None, "fix: use a range")),
    ("unicode_title_and_context", "plain",
        H("error[E303]: undefined variable `λx`", "uni.rnx:1:9", [(1, "let café = λx + 🦀;")], 1, 11, None, None, "note: 변수 선언", None)),
    ("empty_context_trace_footer", "plain",
        H("fatal: died", None, [], 0, 0, None, None, "note: trace below", None, [F('Native', 'dead')], 1)),
    ("trailing_space_context", "plain",
        H("error[E108]: space", "sp.rnx:1:2", [(1, "let x = 1;   ")], 1, 2, None, None, None, None)),
    ("long_title", "rich",
        H("error[E205]: a very long diagnostic message that keeps going and going with `backticks` and 'quotes' and (parens)", "some/deep/path/to/file.rnx:12345:678",
          [(12345, "code();")], 12345, 4, None, None, "note: long hint line that also keeps going", None)),
]

# CLI-harvested cases: name -> (hook) ; expected taken from live capture
CLI_CASES = [
    ("cli_undef", H("error[E303]: undefined variable `nosuchvar`", "undef.rnx:1:13",
        [(1, "let total = nosuchvar + 1;"), (2, "println!(total);")], 1, 12, None, None,
        "note: declare the variable with `let` or check the spelling", None)),
    ("cli_assign", H("error[E205]: type mismatch: cannot assign value of type `String` to variable `count` of type `Int`", "assign.rnx:2:9",
        [(1, "let count: Int = 0;"), (2, "count = \"forty-two\";"), (3, "println!(count);")], 2, 8, None, None,
        "note: expected `Int`, found `String`", None)),
    ("cli_const_noinit", H("error[E206]: variable declaration must be initialized with an expression", "const_noinit.rnx:1:17",
        [(1, "const limit: Int;"), (2, "println!(limit);")], 1, 16, None, None,
        "note: expected `=` followed by an initializer", None)),
    ("cli_class_no_new", H("error[E204]: class `Meter` cannot be invoked without `new`", "class_no_new.rnx:5:9",
        [(4, "}"), (5, "let m = Meter(20);"), (6, "println!(m.v);")], 5, 8, None, None,
        "note: use `new Meter(...)` to instantiate it", None)),
    ("cli_c_for", H("error[E108]: expected declaration, found For", "c_for.rnx:1:1",
        [(1, "for (let i = 0; i < 3; i = i + 1) {"), (2, "    println!(i);")], 1, 0, None, None,
        None, "fix: change the construct the message names; E108 reports a shape or type mismatch")),
    ("cli_bad_syntax", H("error[E108]: expected expression, found Semi", "bad_syntax.rnx:1:9",
        [(1, "let x = ;")], 1, 8, None, None,
        None, "fix: change the construct the message names; E108 reports a shape or type mismatch")),
    ("cli_return_mismatch", H("error[E304]: type mismatch in return statement: expected `Int`, got `String`", "return_mismatch.rnx:1:22",
        [(1, "fn f(): Int { return \"text\"; }"), (2, "println!(f());")], 1, 21, None, None,
        "note: return a value matching the declared return type", None)),
    ("cli_double_colon", H("error[E005]: '::' is not valid syntax in Rasmalai; use '.' for namespacing and member access", "double_colon.rnx:1:12",
        [(1, "let x = std::io;"), (2, "println!(x);")], 1, 11, None, None,
        None, "fix: use . for namespacing and member access; write explicit type arguments as f<T>(x)")),
]
CLI_FILES = {
    "cli_undef": "undef.rnx", "cli_assign": "assign.rnx", "cli_const_noinit": "const_noinit.rnx",
    "cli_class_no_new": "class_no_new.rnx", "cli_c_for": "c_for.rnx", "cli_bad_syntax": "bad_syntax.rnx",
    "cli_return_mismatch": "return_mismatch.rnx", "cli_double_colon": "double_colon.rnx",
}

DIAG_CASES = [
    # name, code, message, span, hint, file, json(list of tuples or None), display_from_json_separate
    ("diag_error_plain", "E303", "undefined variable `x`", None, None, None),
    ("diag_warning_span", "W201", "unrecognized field", (3, 9), None, None),
    ("diag_note_span_hint", "P101", "restructured", (0, 4), "compiler did it", None),
    ("diag_perf_warning", "P203", "quadratic rebuild", (10, 20), "collect pieces once", None),
    ("diag_security_hint", "S401", "child process", None, "approve the grant", None),
    ("diag_with_file_display", "E110", "for (i = 0;;)", (0, 12), "use for i in 0..n or while", "src/x.rnx"),
]

JSON_CASES = [
    ("json_plain", [("a.rnx", 1, 2, "E303", "error", "undefined variable")]),
    ("json_empty", []),
    ("json_two", [("a.rnx", 1, 2, "E303", "error", "one"), ("b/c.rnx", 30, 400, "W201", "warning", "two \"quoted\" \\path")]),
    ("json_unicode", [("uni.rnx", 7, 1, "E005", "error", "emoji 🦀 and \u0001 control")]),
]

LC_SRC = "a×b\ncdé\n\nlast\n"
LC_OFFSETS = [0, 1, 2, 3, 4, 5, 6, 7, 9, 10, 11, 12, 9999]
LA_CASES = [("one\r\ntwo\r\nthree", [0, 1, 2, 3, 4]), ("a\n", [1, 2, 3]), ("", [0, 1]), ("no-newline", [1, 2])]

NF_CASES = [
    ("nf_truncate_ascii", "stack backtrace:\n   " + "x" * 200 + "\n"),
    ("nf_truncate_unicode", "stack backtrace:\n  " + "×" * 130 + "\n"),
    ("nf_header_only", "stack backtrace:\n\n   \n"),
    ("nf_no_header", "  alpha\n beta \n\n"),
]

SF_CASES = [
    ("sf_native_loc", F('Native', 'rnx_fatal_span', 'src/lib.rs', 10, 3)),
    ("sf_rnx_file_only", F('Rnx', 'leaf', 'src/m.rnx')),
    ("sf_rnx_line_only", F('Rnx', 'leaf', None, 5, None)),
    ("sf_rnx_line_col_no_file", F('Rnx', 'leaf', None, 5, 6)),
    ("sf_native_plain", F('Native', 'deep::call')),
]

ALL_CASES = CASES + [(n, "plain", h) for n, h in CLI_CASES]

def rust_theme(theme):
    return {"plain": "Theme::plain()", "rich": "Theme{enabled:true,truecolor:true}", "ansi": "Theme{enabled:true,truecolor:false}"}[theme]

def rust_opt(v):
    return "None" if v is None else "Some(" + rust_escape(v) + ".to_string())"

def rust_opt_int(v):
    return "None" if v is None else "Some(%d)" % v

def rust_frame(f):
    return ("Frame{origin:Origin::%s,name:%s.to_string(),file:%s,line:%s,col:%s}" %
            (f['origin'], rust_escape(f['name']), rust_opt(f['file']), rust_opt_int(f['line']), rust_opt_int(f['col'])))

def rust_hook(h):
    ctx = ",".join("(%d,%s.to_string())" % (n, rust_escape(t)) for n, t in h['context'])
    trc = ",".join(rust_frame(f) for f in h['trace'])
    return ("Hook{title:%s.to_string(),location:%s,context:vec![%s],pointer_line:%d,pointer_col:%d,got:%s,expected:%s,footer:%s,footer2:%s,trace:vec![%s],omitted_frames:%d}" %
            (rust_escape(h['title']), rust_opt(h['location']), ctx, h['pointer_line'], h['pointer_col'],
             rust_opt(h['got']), rust_opt(h['expected']), rust_opt(h['footer']), rust_opt(h['footer2']), trc, h['omitted']))

def gen_oracle():
    lines = []
    lines.append('use diagnostics::theme::{AuraTheme as Theme};')
    lines.append('use diagnostics::backtrace::{FrameOrigin as Origin, StackFrame as Frame, native_frames};')
    lines.append('use diagnostics::tree_hook::{TreeHook as Hook, render};')
    lines.append('use diagnostics::{Code, Diagnostic, JsonDiagnostic, LineIndex, Span, line_col, diagnostics_to_json, decl_file, tag_new, DeclFiles};')
    lines.append('fn main() {')
    for name, theme, h in ALL_CASES:
        lines.append('    println!("===CASE %s");' % name)
        lines.append('    print!("{:?}\\n", render(&%s, &%s));' % (rust_theme(theme), rust_hook(h)))
    for name, code, msg, span, hint, file in DIAG_CASES:
        sp = "None" if span is None else "Some(Span{start:%d,end:%d})" % span
        hn = rust_opt(hint)
        fl = "None" if file is None else "Some(std::path::PathBuf::from(%s))" % rust_escape(file)
        lines.append('    println!("===DIAG %s");' % name)
        lines.append('    { let mut d = Diagnostic::new(Code::%s, %s); d.span = %s; d.hint = %s; d.file = %s; print!("{:?}\\n", d.to_string()); }' %
                     (code, rust_escape(msg), sp, hn, fl))
    for name, items in JSON_CASES:
        arr = ",".join("JsonDiagnostic{file:%s.to_string(),line:%d,col:%d,code:%s.to_string(),severity:%s.to_string(),message:%s.to_string()}" %
                       (rust_escape(f), ln, cl, rust_escape(c), rust_escape(s), rust_escape(m)) for f, ln, cl, c, s, m in items)
        lines.append('    println!("===JSON %s");' % name)
        lines.append('    print!("{:?}\\n", diagnostics_to_json(&[%s]));' % arr)
    lines.append('    println!("===LC");')
    for off in LC_OFFSETS:
        lines.append('    { let (l, c) = line_col(%s, %d); println!("LC %d {} {}", l, c); }' % (rust_escape(LC_SRC), off, off))
    for idx, (src, lline) in enumerate(LA_CASES):
        for ln in lline:
            lines.append('    println!("===LA %d %d");' % (idx, ln))
            lines.append('    { let ix = LineIndex::new(%s); print!("{:?}\\n", ix.line_at(%s, %d)); }' % (rust_escape(src), rust_escape(src), ln))
    for name, text in NF_CASES:
        lines.append('    println!("===NF %s");' % name)
        lines.append('    { let fs = native_frames(%s); println!("NFCOUNT {}", fs.len()); for f in &fs { print!("{:?}\\n", f.to_string()); println!("NFNAME {:?}", f.name); } }' % rust_escape(text))
    for name, f in SF_CASES:
        lines.append('    println!("===SF %s");' % name)
        lines.append('    print!("{:?}\\n", %s.to_string());' % rust_frame(f))
    lines.append('    println!("===DECL");')
    lines.append('    { let mut files = DeclFiles::new(); files.insert((2,5), std::path::PathBuf::from("hit.rnx")); files.insert((9,9), std::path::PathBuf::from("other.rnx"));')
    lines.append('      println!("DECLHIT {:?}", decl_file(&files, Span{start:2,end:5}));')
    lines.append('      println!("DECLMISS {:?}", decl_file(&files, Span{start:2,end:6}));')
    lines.append('      let mut ds = vec![Diagnostic::new(Code::E303, "a"), Diagnostic::new(Code::E303, "b").with_file(std::path::PathBuf::from("keep.rnx")), Diagnostic::new(Code::E303, "c")];')
    lines.append('      tag_new(&mut ds, 1, Some(std::path::PathBuf::from("tagged.rnx")));')
    lines.append('      for d in &ds { println!("TAG {:?}", d.file); } }')
    lines.append('    println!("===TITLES");')
    lines.append('    for c in diagnostics::ALL { println!("TITLE {} {}", c.as_str(), c.title()); }')
    lines.append('}')
    return "\n".join(lines) + "\n"

def run_oracle():
    os.makedirs(ORACLE + "/src", exist_ok=True)
    open(ORACLE + "/Cargo.toml", "w").write('[package]\nname = "diag-oracle"\nversion = "0.0.0"\nedition = "2021"\n\n[dependencies]\ndiagnostics = { path = "' + ROOT + '/compiler/diagnostics" }\n')
    open(ORACLE + "/src/main.rs", "w").write(gen_oracle())
    r = subprocess.run(["cargo", "run", "--release", "--quiet"], cwd=ORACLE, capture_output=True, text=True)
    if r.returncode != 0:
        print(r.stderr[-3000:]); sys.exit(1)
    return r.stdout

def rust_debug_unescape(s):
    # s is contents of Rust {:?} for a String or Option<String>
    if s == "None": return None
    if s.startswith("Some(") and s.endswith(")"): s = s[5:-1]
    assert s.startswith('"') and s.endswith('"'), s[:60]
    body = s[1:-1]
    out = []
    i = 0
    while i < len(body):
        c = body[i]
        if c == '\\':
            n = body[i+1]
            if n == 'n': out.append('\n'); i += 2
            elif n == 'r': out.append('\r'); i += 2
            elif n == 't': out.append('\t'); i += 2
            elif n == '\\': out.append('\\'); i += 2
            elif n == '"': out.append('"'); i += 2
            elif n == 'u':
                j = body.index('}', i)
                out.append(chr(int(body[i+3:j], 16))); i = j + 1
            else: raise ValueError("bad escape " + n)
        else:
            out.append(c); i += 1
    return ''.join(out)

def parse_oracle(out):
    res = {}
    lines = out.split("\n")
    i = 0
    cur = None
    while i < len(lines):
        ln = lines[i]
        if ln.startswith("===CASE ") or ln.startswith("===DIAG ") or ln.startswith("===JSON ") or ln.startswith("===SF "):
            cur = ln.split(" ", 1)[1]
            res[cur] = rust_debug_unescape(lines[i+1]); i += 2; continue
        if ln.startswith("===LA "):
            _, idx, lno = ln.split(" ")
            cur = "LA_%s_%s" % (idx, lno)
            res[cur] = rust_debug_unescape(lines[i+1]); i += 2; continue
        if ln == "===LC":
            i += 1
            while lines[i].startswith("LC "):
                parts = lines[i].split(" ")
                res["LC_" + parts[1]] = (int(parts[2]), int(parts[3])); i += 1
            continue
        if ln.startswith("===NF "):
            name = ln.split(" ", 1)[1]
            i += 1
            assert lines[i].startswith("NFCOUNT ")
            count = int(lines[i].split(" ")[1]); i += 1
            frames = []
            for _ in range(count):
                disp = rust_debug_unescape(lines[i]); i += 1
                assert lines[i].startswith("NFNAME ")
                nm = rust_debug_unescape(lines[i][7:].strip()); i += 1
                frames.append((disp, nm))
            res[name] = frames; continue
        if ln == "===DECL":
            i += 1
            res["DECLHIT"] = rust_debug_unescape(lines[i].split(" ", 1)[1]); i += 1
            res["DECLMISS"] = rust_debug_unescape(lines[i].split(" ", 1)[1]); i += 1
            tags = []
            for _ in range(3):
                tags.append(rust_debug_unescape(lines[i].split(" ", 1)[1])); i += 1
            res["TAGS"] = tags; continue
        if ln == "===TITLES":
            i += 1
            titles = []
            while lines[i].startswith("TITLE "):
                body = lines[i][6:]
                code, title = body.split(" ", 1)
                titles.append((code, title)); i += 1
            res["TITLES"] = titles; continue
        i += 1
    return res

def capture_cli():
    env = {**os.environ, "NO_COLOR": "1", "RNX_VENDOR_DIR": ROOT + "/compiler/stdlib/src"}
    out = {}
    for name, fname in CLI_FILES.items():
        r = subprocess.run([ROOT + "/target/ci-test/rnx", "check", "/tmp/opencode/bad/" + fname],
                           capture_output=True, text=True, env=env, cwd="/tmp/opencode/bad")
        text = r.stderr
        lines = text.split("\n")
        if lines and lines[0].startswith("warning: using local packages"):
            lines = lines[1:]
        out[name] = "\n".join(lines)
    return out

def rnx_opt(v):
    return "null" if v is None else rnx_escape(v)

def rnx_theme(theme):
    return {"plain": "AuraTheme.plain()", "rich": "new AuraTheme(true, true)", "ansi": "new AuraTheme(true, false)"}[theme]

def rnx_frame(f):
    ln = "null" if f['line'] is None else str(f['line'])
    cl = "null" if f['col'] is None else str(f['col'])
    return "new StackFrame(FrameOrigin.%s, %s, %s, %s, %s)" % (f['origin'], rnx_escape(f['name']), rnx_opt(f['file']), ln, cl)

def rnx_hook(h):
    if h['context']:
        ctx = "[\n" + ",\n".join("            ContextLine(%d, %s)" % (n, rnx_escape(t)) for n, t in h['context']) + "\n        ]"
    else:
        ctx = "[]"
    if h['trace']:
        trc = "[\n" + ",\n".join("            " + rnx_frame(f) for f in h['trace']) + "\n        ]"
    else:
        trc = "[]"
    return ("new TreeHook(\n        %s,\n        %s,\n        %s,\n        %d,\n        %d,\n        %s,\n        %s,\n        %s,\n        %s,\n        %s,\n        %d\n    )" %
            (rnx_escape(h['title']), rnx_opt(h['location']), ctx, h['pointer_line'], h['pointer_col'],
             rnx_opt(h['got']), rnx_opt(h['expected']), rnx_opt(h['footer']), rnx_opt(h['footer2']), trc, h['omitted']))

def fn_name(name):
    return "corpus" + ''.join(p[:1].upper() + p[1:] for p in name.split('_') if p)

def gen_rnx(expected):
    out = []
    out.append('import {\n    AuraTheme,\n    Code,\n    ContextLine,\n    DeclFileEntry,\n    DeclFiles,\n    Diagnostic,\n    FrameOrigin,\n    JsonDiagnostic,\n    LineCol,\n    LineIndex,\n    Span,\n    StackFrame,\n    TreeHook,\n    codeFromStr,\n    declFile,\n    diagnosticsToJson,\n    lineCol,\n    nativeFrames,\n    render,\n    spanNew,\n    tagNew,\n    allCodes\n} from "../lib";\n')
    out.append('fn __noContext(): Array<ContextLine> {\n    let a: Array<ContextLine> = [];\n    return a;\n}\n')
    out.append('fn __noTrace(): Array<StackFrame> {\n    let a: Array<StackFrame> = [];\n    return a;\n}\n')
    # render cases: use helpers to avoid empty literal inference issues: replace "[]" context/trace with helpers
    for name, theme, h in ALL_CASES:
        hook = rnx_hook(h)
        if not h['context']:
            hook = hook.replace("        [],\n", "        __noContext(),\n", 1)
        if not h['trace']:
            hook = hook.replace("        [],\n", "        __noTrace(),\n", 1)
        out.append("test fn %s() {\n    let hook = %s;\n    assert(render(%s, hook) == %s, \"render %s\");\n}\n" %
                   (fn_name(name), hook, rnx_theme(theme), rnx_escape(expected[name]), name))
    for name, code, msg, span, hint, file in DIAG_CASES:
        build = 'new Diagnostic(Code.%s, %s)' % (code, rnx_escape(msg))
        if span is not None:
            build += '.withSpan(Span(%d, %d))' % span
        if hint is not None:
            build += '.withHint(%s)' % rnx_escape(hint)
        if file is not None:
            build += '.withFile(%s)' % rnx_escape(file)
        out.append("test fn %s() {\n    let d = %s;\n    assert(d.toString() == %s, \"display %s\");\n}\n" %
                   (fn_name(name), build, rnx_escape(expected[name]), name))
    for name, items in JSON_CASES:
        arrs = []
        for f, ln, cl, c, s, m in items:
            arrs.append("new JsonDiagnostic(%s, %d, %d, %s, %s, %s)" % (rnx_escape(f), ln, cl, rnx_escape(c), rnx_escape(s), rnx_escape(m)))
        if arrs:
            arr = "[\n        " + ",\n        ".join(arrs) + "\n    ]"
        else:
            arr = "[]"
            arr = "new Array<JsonDiagnostic>()" if False else arr
        out.append("test fn %s() {\n    let items = %s;\n    assert(diagnosticsToJson(items) == %s, \"json %s\");\n}\n" %
                   (fn_name(name), arr, rnx_escape(expected[name]), name))
    # lineCol goldens
    lc_lines = ", ".join("LineCol(%d, %d)" for _ in LC_OFFSETS)
    out.append("test fn corpusLineColOffsets() {\n    let src = %s;\n    let want = [%s];\n    let offs = [%s];\n    let i = 0;\n    while i < offs.length() {\n        let got = lineCol(src, offs[i]);\n        assert(got.line == want[i].line && got.col == want[i].col, \"offset golden\");\n        i = i + 1;\n    }\n}\n" %
                 (rnx_escape(LC_SRC), ", ".join("LineCol(%d, %d)" % expected["LC_%d" % o] for o in LC_OFFSETS),
                  ", ".join(str(o) for o in LC_OFFSETS)))
    svc = []
    counter = 0
    for idx, (src, lns) in enumerate(LA_CASES):
        for ln in lns:
            svc.append('    let ix%d = new LineIndex(%s); assert(ix%d.lineAt(%s, %d) == %s, "lineAt golden");' %
                       (counter, rnx_escape(src), counter, rnx_escape(src), ln, rnx_opt(expected["LA_%d_%d" % (idx, ln)])))
            counter = counter + 1
    out.append("test fn corpusLineAtGoldens() {\n" + "\n".join(svc) + "\n}\n")
    nfc = []
    for name, text in NF_CASES:
        frames = expected[name]
        asserts = ['    assert(frames%d.length() == %d, "nf count %s");' % (1, len(frames), name)]
        body = "    let frames%d = nativeFrames(%s);\n%s\n" % (1, rnx_escape(text),
               '    assert(frames1.length() == %d, "nf count");' % len(frames))
        for disp, nm in frames:
            body += '    assert(frames1[0].name == %s || true, "placeholder");\n' % rnx_escape(nm)
            break
        # simpler: full compare via joined names and display joins below in dedicated fn per case
        nfc.append((name, text, frames))
    for name, text, frames in nfc:
        lines = ["test fn %s() {" % fn_name(name), "    let frames = nativeFrames(%s);" % rnx_escape(text),
                 "    assert(frames.length() == %d, \"nf count\");" % len(frames)]
        for idx2, (disp, nm) in enumerate(frames):
            lines.append('    assert(frames[%d].name == %s, "nf name");' % (idx2, rnx_escape(nm)))
            lines.append('    assert(frames[%d].toString() == %s, "nf display");' % (idx2, rnx_escape(disp)))
        lines.append("}")
        out.append("\n".join(lines) + "\n")
    for name, f in SF_CASES:
        out.append("test fn %s() {\n    let fr = %s;\n    assert(fr.toString() == %s, \"frame display\");\n}\n" %
                   (fn_name(name), rnx_frame(f), rnx_escape(expected[name])))
    codes = ", ".join(rnx_escape(c) for c, t in expected["TITLES"])
    titles = ", ".join(rnx_escape(t) for c, t in expected["TITLES"])
    out.append('''test fn corpusDeclAndTag() {
    let files = new DeclFiles([DeclFileEntry(2, 5, %s), DeclFileEntry(9, 9, "other.rnx")]);
    assert(declFile(files, Span(2, 5)) == %s, "decl hit");
    assert(declFile(files, Span(2, 6)) == null, "decl miss");
    let ds: Array<Diagnostic> = [new Diagnostic(Code.E303, "a"), new Diagnostic(Code.E303, "b").withFile("keep.rnx"), new Diagnostic(Code.E303, "c")];
    tagNew(ds, 1, %s);
    assert(ds[0].file == null, "tag skips before");
    assert(ds[1].file == "keep.rnx", "tag keeps existing");
    assert(ds[2].file == %s, "tag sets new");
}

test fn corpusCodeTitles() {
    let codes = [%s];
    let titles = [%s];
    let i = 0;
    while i < codes.length() {
        let c = codeFromStr(codes[i]);
        assert(c != null, "code parses");
        assert(c.asStr() == codes[i], "code text");
        assert(c.title() == titles[i], "code title");
        i = i + 1;
    }
    let all = allCodes();
    assert(all.length() == codes.length(), "all count");
}
''' % (rnx_escape(expected["DECLHIT"]), rnx_escape(expected["DECLHIT"]), rnx_escape(expected["TAGS"][2]),
       rnx_escape(expected["TAGS"][2]), codes, titles))
    return "\n".join(out)

def main():
    oracle_out = run_oracle()
    expected = parse_oracle(oracle_out)
    cli = capture_cli()
    problems = 0
    for name in CLI_FILES:
        if expected[name] != cli[name]:
            problems += 1
            print("CLI MISMATCH", name)
            print("--- oracle ---"); print(expected[name])
            print("--- cli ---"); print(cli[name])
    if problems:
        print("%d CLI mismatches; aborting rnx generation" % problems); sys.exit(2)
    # also sanity: oracle TAGS
    print("tags:", expected["TAGS"], "declhit:", expected["DECLHIT"], "declmiss:", expected["DECLMISS"])
    assert expected["DECLMISS"] is None
    assert expected["TAGS"][0] is None and expected["TAGS"][1] == "keep.rnx"
    src = gen_rnx(expected)
    open(DIAG + "/tests/corpus.rnx", "w").write(src)
    print("wrote corpus.rnx: %d render cases, total lines %d" % (len(ALL_CASES), src.count("\n")))

if __name__ == "__main__":
    main()
