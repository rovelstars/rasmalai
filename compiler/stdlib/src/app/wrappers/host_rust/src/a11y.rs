use std::collections::{BTreeMap, BTreeSet};
use std::sync::{mpsc, Arc, Mutex};

use accesskit::{
    Action, ActionData, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler,
    Invalid, Live, Node, NodeId, Rect, Role, Toggled, TreeInfo, TreeId, TreeUpdate,
};

pub struct A11yActivation(pub Arc<Mutex<Option<TreeUpdate>>>);

impl ActivationHandler for A11yActivation {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.0.lock().ok().and_then(|tree| tree.clone())
    }
}

pub struct A11yActions(pub mpsc::Sender<ActionRequest>);

impl ActionHandler for A11yActions {
    fn do_action(&mut self, request: ActionRequest) {
        let _ = self.0.send(request);
    }
}

pub struct A11yDeactivation;

impl DeactivationHandler for A11yDeactivation {
    fn deactivate_accessibility(&mut self) {}
}

const A11Y_MAGIC: u32 = 42394;
const A11Y_VERSION_V5: u32 = 5;
const A11Y_VERSION_V6: u32 = 6;
const A11Y_HEADER_V4: usize = 8;
const A11Y_HEADER_V5: usize = 16;
const A11Y_HEADER_V6: usize = 16;
const A11Y_STRIDE_V4: usize = 52;
const A11Y_STRIDE_V5: usize = 96;
const A11Y_STRIDE_V6: usize = 112;
const A11Y_V6_LABEL: usize = 96;
const A11Y_V6_DESCRIBED_BY: usize = 100;
const A11Y_V6_CONTROLS: usize = 104;
const A11Y_V6_ANNOUNCE: usize = 108;

#[derive(Clone, Debug)]
pub struct A11yRecord {
    id: i32,
    parent: i32,
    role: i32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    actions: u32,
    flags: u32,
    name: String,
    value: String,
    expanded: i32,
    invalid: u32,
    level: u32,
    live: u32,
    value_min: f64,
    value_max: f64,
    value_step: f64,
    description: String,
    label_id: i32,
    described_by_id: i32,
    controls_id: i32,
    announce_seq: u32,
}

fn read_u32(data: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    if end > data.len() {
        return None;
    }
    Some(u32::from_le_bytes([
        data[off],
        data[off + 1],
        data[off + 2],
        data[off + 3],
    ]))
}

fn read_i32(data: &[u8], off: usize) -> Option<i32> {
    read_u32(data, off).map(|v| v as i32)
}

fn read_f64(data: &[u8], off: usize) -> Option<f64> {
    let end = off.checked_add(8)?;
    if end > data.len() {
        return None;
    }
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&data[off..end]);
    Some(f64::from_le_bytes(bytes))
}

fn read_string(data: &[u8], off: u32, len: u32) -> String {
    let start = off as usize;
    let Some(end) = start.checked_add(len as usize) else {
        return String::new();
    };
    data.get(start..end)
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default()
}

fn parse_a11y(data: &[u8]) -> Vec<A11yRecord> {
    if read_u32(data, 0) != Some(A11Y_MAGIC) {
        return Vec::new();
    }
    if data.len() >= A11Y_HEADER_V6 {
        match read_u32(data, 12) {
            Some(stride) if stride as usize == A11Y_STRIDE_V6 => {
                return parse_a11y_v6(data).unwrap_or_default();
            }
            Some(stride) if stride as usize == A11Y_STRIDE_V5 => {
                return parse_a11y_v5(data).unwrap_or_default();
            }
            _ => {}
        }
    }
    parse_a11y_v4(data)
}

fn parse_record_v5_at(data: &[u8], o: usize) -> Option<A11yRecord> {
    let name_off = read_u32(data, o + 36)?;
    let name_len = read_u32(data, o + 40)?;
    let value_off = read_u32(data, o + 44)?;
    let value_len = read_u32(data, o + 48)?;
    let desc_len = read_u32(data, o + 92)?;
    Some(A11yRecord {
        id: read_i32(data, o)?,
        parent: read_i32(data, o + 4)?,
        role: read_i32(data, o + 8)?,
        x: read_i32(data, o + 12)?,
        y: read_i32(data, o + 16)?,
        w: read_i32(data, o + 20)?,
        h: read_i32(data, o + 24)?,
        actions: read_u32(data, o + 28)?,
        flags: read_u32(data, o + 32)?,
        name: read_string(data, name_off, name_len),
        value: read_string(data, value_off, value_len),
        expanded: read_i32(data, o + 52)?,
        invalid: read_u32(data, o + 56)?,
        level: read_u32(data, o + 60)?,
        live: read_u32(data, o + 64)?,
        value_min: read_f64(data, o + 68)?,
        value_max: read_f64(data, o + 76)?,
        value_step: read_f64(data, o + 84)?,
        description: read_string(data, value_off.saturating_add(value_len), desc_len),
        label_id: 0,
        described_by_id: 0,
        controls_id: 0,
        announce_seq: 0,
    })
}

fn parse_a11y_v5(data: &[u8]) -> Option<Vec<A11yRecord>> {
    if read_u32(data, 0)? != A11Y_MAGIC {
        return None;
    }
    if read_u32(data, 4)? != A11Y_VERSION_V5 {
        return None;
    }
    let count = read_u32(data, 8)? as usize;
    if read_u32(data, 12)? as usize != A11Y_STRIDE_V5 {
        return None;
    }
    let total = A11Y_HEADER_V5.checked_add(count.checked_mul(A11Y_STRIDE_V5)?)?;
    if total > data.len() {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    let mut i = 0;
    while i < count {
        out.push(parse_record_v5_at(
            data,
            A11Y_HEADER_V5 + i * A11Y_STRIDE_V5,
        )?);
        i += 1;
    }
    Some(out)
}

fn parse_a11y_v6(data: &[u8]) -> Option<Vec<A11yRecord>> {
    if read_u32(data, 0)? != A11Y_MAGIC {
        return None;
    }
    if read_u32(data, 4)? != A11Y_VERSION_V6 {
        return None;
    }
    let count = read_u32(data, 8)? as usize;
    if read_u32(data, 12)? as usize != A11Y_STRIDE_V6 {
        return None;
    }
    let total = A11Y_HEADER_V6.checked_add(count.checked_mul(A11Y_STRIDE_V6)?)?;
    if total > data.len() {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    let mut i = 0;
    while i < count {
        let o = A11Y_HEADER_V6 + i * A11Y_STRIDE_V6;
        let mut record = parse_record_v5_at(data, o)?;
        record.label_id = read_i32(data, o + A11Y_V6_LABEL)?;
        record.described_by_id = read_i32(data, o + A11Y_V6_DESCRIBED_BY)?;
        record.controls_id = read_i32(data, o + A11Y_V6_CONTROLS)?;
        record.announce_seq = read_u32(data, o + A11Y_V6_ANNOUNCE)?;
        out.push(record);
        i += 1;
    }
    Some(out)
}

fn parse_a11y_v4(data: &[u8]) -> Vec<A11yRecord> {
    let Some(count) = read_u32(data, 4) else {
        return Vec::new();
    };
    let Some(total) = count
        .checked_mul(A11Y_STRIDE_V4 as u32)
        .and_then(|n| n.checked_add(A11Y_HEADER_V4 as u32))
    else {
        return Vec::new();
    };
    if total as usize > data.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < count as usize {
        let o = A11Y_HEADER_V4 + i * A11Y_STRIDE_V4;
        let Some(id) = read_i32(data, o) else { break };
        let Some(parent) = read_i32(data, o + 4) else { break };
        let Some(role) = read_i32(data, o + 8) else { break };
        let Some(x) = read_i32(data, o + 12) else { break };
        let Some(y) = read_i32(data, o + 16) else { break };
        let Some(w) = read_i32(data, o + 20) else { break };
        let Some(h) = read_i32(data, o + 24) else { break };
        let Some(actions) = read_u32(data, o + 28) else { break };
        let Some(flags) = read_u32(data, o + 32) else { break };
        let Some(name_off) = read_u32(data, o + 36) else { break };
        let Some(name_len) = read_u32(data, o + 40) else { break };
        let Some(value_off) = read_u32(data, o + 44) else { break };
        let Some(value_len) = read_u32(data, o + 48) else { break };
        out.push(A11yRecord {
            id,
            parent,
            role,
            x,
            y,
            w,
            h,
            actions,
            flags,
            name: read_string(data, name_off, name_len),
            value: read_string(data, value_off, value_len),
            expanded: -1,
            invalid: 0,
            level: 0,
            live: 0,
            value_min: 0.0,
            value_max: 0.0,
            value_step: 0.0,
            description: String::new(),
            label_id: 0,
            described_by_id: 0,
            controls_id: 0,
            announce_seq: 0,
        });
        i += 1;
    }
    out
}

fn role_for(id: i32) -> Role {
    match id {
        4 | 5 => Role::Label,
        6 => Role::Button,
        7 => Role::Slider,
        8 => Role::Switch,
        9 | 10 | 13 => Role::RadioButton,
        11 => Role::TextInput,
        12 => Role::Dialog,
        14 => Role::List,
        15 => Role::ListItem,
        16 => Role::Canvas,
        21 => Role::Splitter,
        22 => Role::ProgressIndicator,
        23 => Role::Image,
        25 => Role::Tab,
        26 => Role::MenuBar,
        27 => Role::MenuItem,
        29 => Role::Link,
        _ => Role::GenericContainer,
    }
}

fn node_id(id: i32) -> NodeId {
    NodeId(id as u64 + 1)
}

fn root_record(records: &[A11yRecord]) -> Option<&A11yRecord> {
    records
        .iter()
        .find(|r| r.parent < 0)
        .or_else(|| records.first())
}

fn focus_record(records: &[A11yRecord]) -> Option<&A11yRecord> {
    records.iter().find(|r| r.flags & 4 != 0)
}

fn focus_id(records: &[A11yRecord]) -> Option<NodeId> {
    focus_record(records)
        .or_else(|| root_record(records))
        .map(|r| node_id(r.id))
}

fn build_node(records: &[A11yRecord], r: &A11yRecord) -> Node {
    let mut b = Node::new(role_for(r.role));
    if !r.name.is_empty() {
        b.set_label(r.name.clone());
    }
    if !r.value.is_empty() {
        b.set_value(r.value.clone());
    }
    b.set_bounds(Rect {
        x0: r.x as f64,
        y0: r.y as f64,
        x1: (r.x + r.w) as f64,
        y1: (r.y + r.h) as f64,
    });
    if r.actions & 1 != 0 {
        b.add_action(Action::Click);
    }
    if r.actions & 2 != 0 {
        b.add_action(Action::Click);
    }
    if r.actions & 4 != 0 {
        b.add_action(Action::SetValue);
    }
    if r.actions != 0 {
        b.add_action(Action::Focus);
    }
    if r.flags & 1 != 0 {
        b.set_toggled(Toggled::True);
    }
    if r.flags & 2 != 0 {
        b.set_disabled();
    }
    if r.flags & 8 != 0 {
        b.set_hidden();
    }
    if r.flags & 16 != 0 {
        b.set_selected(true);
    }
    if r.flags & 32 != 0 {
        b.set_busy();
    }
    if r.flags & 64 != 0 {
        b.set_required();
    }
    match r.expanded {
        1 => b.set_expanded(true),
        0 => b.set_expanded(false),
        _ => {}
    }
    match r.invalid {
        1 => b.set_invalid(Invalid::True),
        2 => b.set_invalid(Invalid::Spelling),
        3 => b.set_invalid(Invalid::Grammar),
        _ => {}
    }
    if r.level > 0 {
        b.set_level(r.level as usize);
    }
    match r.live {
        1 => b.set_live(Live::Polite),
        2 => b.set_live(Live::Assertive),
        _ => {}
    }
    if r.value_max > r.value_min {
        b.set_min_numeric_value(r.value_min);
        b.set_max_numeric_value(r.value_max);
        if r.value_step > 0.0 {
            b.set_numeric_value_step(r.value_step);
        }
        if let Ok(v) = r.value.trim().parse::<f64>() {
            b.set_numeric_value(v);
        }
    }
    if !r.description.is_empty() {
        b.set_description(r.description.clone());
    }
    if r.label_id > 0 {
        b.set_labelled_by([node_id(r.label_id)]);
    }
    if r.described_by_id > 0 {
        b.set_described_by([node_id(r.described_by_id)]);
    }
    if r.controls_id > 0 {
        b.set_controls([node_id(r.controls_id)]);
    }
    for child in records.iter().filter(|c| c.parent == r.id) {
        b.push_child(node_id(child.id));
    }
    b
}

fn build_a11y(records: &[A11yRecord]) -> Option<TreeUpdate> {
    if records.is_empty() {
        return None;
    }
    let root_rec = root_record(records)?;
    let root = node_id(root_rec.id);
    let focus = focus_id(records)?;
    let nodes: Vec<(NodeId, Node)> = records
        .iter()
        .map(|r| (node_id(r.id), build_node(records, r)))
        .collect();
    Some(TreeUpdate {
        nodes,
        tree: Some(TreeInfo::new(root)),
        tree_id: TreeId::ROOT,
        focus,
    })
}

fn same_content(a: &A11yRecord, b: &A11yRecord) -> bool {
    a.id == b.id
        && a.parent == b.parent
        && a.role == b.role
        && a.x == b.x
        && a.y == b.y
        && a.w == b.w
        && a.h == b.h
        && a.actions == b.actions
        && (a.flags & !4) == (b.flags & !4)
        && a.name == b.name
        && a.value == b.value
        && a.expanded == b.expanded
        && a.invalid == b.invalid
        && a.level == b.level
        && a.live == b.live
        && a.value_min.to_bits() == b.value_min.to_bits()
        && a.value_max.to_bits() == b.value_max.to_bits()
        && a.value_step.to_bits() == b.value_step.to_bits()
        && a.description == b.description
        && a.label_id == b.label_id
        && a.described_by_id == b.described_by_id
        && a.controls_id == b.controls_id
        && a.announce_seq == b.announce_seq
}

fn valid_structure(records: &[A11yRecord], map: &BTreeMap<i32, &A11yRecord>, root: i32) -> bool {
    for record in records {
        let mut id = record.id;
        let mut guard = 0;
        while id != root {
            let Some(current) = map.get(&id) else {
                return false;
            };
            if current.parent < 0 {
                return false;
            }
            id = current.parent;
            guard += 1;
            if guard > records.len() {
                return false;
            }
        }
    }
    true
}

fn diff_a11y_with_focus(
    prev: &[A11yRecord],
    prev_focus: Option<NodeId>,
    next: &[A11yRecord],
    next_focus: Option<NodeId>,
) -> Option<TreeUpdate> {
    if next.is_empty() {
        return None;
    }
    if prev.is_empty() {
        return build_a11y(next);
    }
    let prev_root = root_record(prev)?;
    let next_root = root_record(next)?;
    if prev_root.id != next_root.id {
        return build_a11y(next);
    }

    let prev_map: BTreeMap<i32, &A11yRecord> = prev.iter().map(|r| (r.id, r)).collect();
    let next_map: BTreeMap<i32, &A11yRecord> = next.iter().map(|r| (r.id, r)).collect();
    if prev_map.len() != prev.len()
        || next_map.len() != next.len()
        || !valid_structure(prev, &prev_map, prev_root.id)
        || !valid_structure(next, &next_map, next_root.id)
    {
        return build_a11y(next);
    }

    let mut changed = prev_map.len() != next_map.len() || prev_focus != next_focus;
    let mut include: BTreeSet<i32> = BTreeSet::new();
    include.insert(next_root.id);
    if let Some(record) = focus_record(next) {
        include.insert(record.id);
    }

    for (id, record) in &next_map {
        match prev_map.get(id) {
            Some(old) => {
                if !same_content(old, record) {
                    changed = true;
                    include.insert(*id);
                }
                if old.parent != record.parent {
                    changed = true;
                    include.insert(*id);
                    if old.parent >= 0 && next_map.contains_key(&old.parent) {
                        include.insert(old.parent);
                    }
                    if record.parent >= 0 {
                        include.insert(record.parent);
                    }
                }
            }
            None => {
                changed = true;
                include.insert(*id);
                if record.parent >= 0 {
                    include.insert(record.parent);
                }
            }
        }
    }

    for (id, old) in &prev_map {
        if !next_map.contains_key(id) {
            changed = true;
            if old.parent >= 0 && next_map.contains_key(&old.parent) {
                include.insert(old.parent);
            }
        }
    }

    if !changed {
        return None;
    }

    let mut nodes: Vec<(NodeId, Node)> = include
        .into_iter()
        .filter_map(|id| {
            next_map
                .get(&id)
                .map(|r| (node_id(id), build_node(next, r)))
        })
        .collect();
    nodes.sort_by_key(|(id, _)| id.0);
    Some(TreeUpdate {
        nodes,
        tree: None,
        tree_id: TreeId::ROOT,
        focus: next_focus.unwrap_or_else(|| node_id(next_root.id)),
    })
}

pub struct A11yState {
    pub full: Arc<Mutex<Option<TreeUpdate>>>,
    pub action_tx: Option<mpsc::Sender<ActionRequest>>,
    actions: mpsc::Receiver<ActionRequest>,
    previous: Vec<A11yRecord>,
    previous_focus: Option<NodeId>,
}

impl A11yState {
    pub fn new() -> Self {
        let full = Arc::new(Mutex::new(None));
        let (tx, actions) = mpsc::channel();
        Self {
            full,
            action_tx: Some(tx),
            actions,
            previous: Vec::new(),
            previous_focus: None,
        }
    }

    pub fn update(&mut self, data: &[u8]) -> (usize, Option<TreeUpdate>) {
        let records = parse_a11y(data);
        if records.is_empty() {
            self.previous.clear();
            self.previous_focus = None;
            return (0, None);
        }
        let next_focus = focus_id(&records);
        let update = diff_a11y_with_focus(&self.previous, self.previous_focus, &records, next_focus);
        if let Some(full) = build_a11y(&records) {
            if let Ok(mut slot) = self.full.lock() {
                *slot = Some(full);
            }
        }
        if update.is_some() {
            self.previous = records.clone();
            self.previous_focus = next_focus;
        }
        if std::env::var_os("RNX_TRACE").is_some() {
            eprintln!("a11y nodes={}", records.len());
        }
        (records.len(), update)
    }

    pub fn drain(&mut self) -> Vec<(i32, i32, Vec<u8>)> {
        let mut out = Vec::new();
        while let Ok(request) = self.actions.try_recv() {
            let node = request.target_node.0 as i32 - 1;
            match request.action {
                Action::Click => out.push((node, 0, Vec::new())),
                Action::Focus => out.push((node, 1, Vec::new())),
                Action::Increment => out.push((node, 2, Vec::new())),
                Action::Decrement => out.push((node, 3, Vec::new())),
                Action::SetValue => {
                    let text = match request.data {
                        Some(ActionData::Value(v)) => v.to_string(),
                        _ => String::new(),
                    };
                    out.push((node, 4, text.into_bytes()));
                }
                _ => {}
            }
        }
        out
    }
}
