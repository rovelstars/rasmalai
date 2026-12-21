use super::*;

impl<'a> Machine<'a> {
    pub(super) fn gmap_key(v: &Value) -> Result<crate::value::GMapKey, ExecError> {
        match v {
            Value::Int(i) => Ok(crate::value::GMapKey::Int(*i)),
            Value::Float(f, _) => {
                let bits = if f.is_nan() { f64::NAN.to_bits() } else { f.to_bits() };
                Ok(crate::value::GMapKey::Float(bits))
            }
            Value::Bool(b) => Ok(crate::value::GMapKey::Bool(*b)),
            Value::Str(s) => Ok(crate::value::GMapKey::Str(s.to_string())),
            Value::Obj { slot, epoch } => Ok(crate::value::GMapKey::Obj(*slot, *epoch)),
            other => Err(ExecError::Fatal(format!("unhashable key type `{}`", other.display()))),
        }
    }


    pub(super) fn json_from_tape(
        &mut self,
        doc: &crate::native::json_tape::JsonDoc,
        idx: usize,
    ) -> Result<Value, ExecError> {
        use crate::native::json_tape::*;
        match tape_tag(doc.nodes[idx]) {
            TAPE_NULL => Ok(Value::Null),
            TAPE_BOOL => Ok(Value::Bool(bool_at(doc, idx))),
            TAPE_INT => Ok(Value::Int(int_at(doc, idx))),
            TAPE_FLOAT => Ok(Value::Float(float_at(doc, idx), FloatKind::Strict)),
            TAPE_STR => match std::str::from_utf8(str_at(doc, idx)) {
                Ok(s) => Ok(Value::Str(std::sync::Arc::from(s.to_string()))),
                Err(_) => Ok(Value::Str(std::sync::Arc::from(
                    String::from_utf8_lossy(str_at(doc, idx)).into_owned(),
                ))),
            },
            TAPE_ARRAY => {
                let mut elems = Vec::with_capacity(array_count(&doc.nodes, idx));
                for e in array_iter(&doc.nodes, idx) {
                    elems.push(self.json_from_tape(doc, e)?);
                }
                Ok(self.new_array(elems))
            }
            _ => {
                let h = self.gmaps.alloc();
                self.json_maps.insert(h);
                self.json_refs.insert(h, 1);
                for (k, v) in object_iter(&doc.nodes, idx) {
                    let key = match std::str::from_utf8(key_at(doc, k)) {
                        Ok(s) => s.to_string(),
                        Err(_) => String::from_utf8_lossy(key_at(doc, k)).into_owned(),
                    };
                    let child = self.json_from_tape(doc, v)?;
                    let kept = self.shared(child);
                    self.gmaps.with_mut(h, |m| {
                        m.set(crate::value::GMapKey::Str(key), kept)
                    });
                }
                Ok(Value::Pointer(h))
            }
        }
    }


    pub(super) fn typed_to_value(
        &mut self,
        v: crate::native::json_tape::TypedVal,
    ) -> Result<Value, ExecError> {
        use crate::native::json_tape::TypedVal;
        match v {
            TypedVal::Null => Ok(Value::Null),
            TypedVal::Bool(b) => Ok(Value::Bool(b)),
            TypedVal::Int(n) => Ok(Value::Int(n)),
            TypedVal::Float(f) => Ok(Value::Float(f, FloatKind::Strict)),
            TypedVal::Str(bytes) => match String::from_utf8(bytes) {
                Ok(s) => Ok(Value::Str(std::sync::Arc::from(s))),
                Err(e) => Ok(Value::Str(std::sync::Arc::from(String::from_utf8_lossy(e.as_bytes()).into_owned()))),
            },
            TypedVal::Nested(doc) => self.json_from_tape(&doc, 0),
        }
    }


    pub(super) fn json_retain_ref(&mut self, h: i64) {
        if let Some(r) = self.json_refs.get_mut(&h) {
            *r += 1;
        }
    }

    pub(super) fn json_release_ref(&mut self, h: i64) -> Result<(), ExecError> {
        if !self.json_maps.contains(&h) {
            return Ok(());
        }
        let refs = self.json_refs.get_mut(&h);
        match refs {
            Some(r) if *r > 1 => {
                *r -= 1;
                return Ok(());
            }
            Some(r) => *r = 0,
            None => {}
        }
        self.json_maps.remove(&h);
        self.json_refs.remove(&h);
        if let Some(mut st) = self.gmaps.remove(h) {
            for v in st.drain() {
                match v {
                    Value::Pointer(ph) if self.json_maps.contains(&ph) => {
                        self.json_release_ref(ph)?;
                    }
                    other => self.drop_value(other)?,
                }
            }
        }
        Ok(())
    }


    pub(super) fn json_write(&self, out: &mut String, v: &Value, depth: usize) -> Result<(), ExecError> {
        if depth > 64 {
            return Err(ExecError::Fatal("json max depth exceeded".to_string()));
        }
        match v {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Int(i) => crate::native::json_push_int(out, *i),
            Value::Pointer(h) if self.json_maps.contains(h) => {
                out.push('{');
                let mut first = true;
                let count = self.gmaps.with(*h, |m| m.entries.len()).unwrap_or(0);
                for idx in 0..count {
                    let entry = self.gmaps.with(*h, |m| {
                        let e = m.entries.get(idx)?;
                        if !e.active {
                            return None;
                        }
                        match &e.key {
                            crate::value::GMapKey::Str(ks) => Some((ks.clone(), e.val.clone())),
                            _ => None,
                        }
                    });
                    let Some(entry) = entry.flatten() else {
                        continue;
                    };
                    let (ks, val) = entry;
                    if !first {
                        out.push(',');
                    }
                    first = false;
                    out.push('"');
                    crate::native::json_escape_into(out, &ks);
                    out.push('"');
                    out.push(':');
                    self.json_write(out, &val, depth + 1)?;
                }
                out.push('}');
            }
            Value::Float(f, _) => {
                crate::native::json_fmt_float_into(out, *f);
            }
            Value::Str(s) => {
                out.push('"');
                crate::native::json_escape_into(out, s);
                out.push('"');
            }
            Value::Array { id } => {
                out.push('[');
                let count = self.arrays.len(*id).unwrap_or(0);
                let mut first = true;
                for i in 0..count {
                    let elem = self
                        .arrays
                        .with_live(*id, |live| live.elems.get(i).cloned());
                    let Some(e) = elem.flatten() else {
                        break;
                    };
                    if !first {
                        out.push(',');
                    }
                    first = false;
                    self.json_write(out, &e, depth + 1)?;
                }
                out.push(']');
            }
            _ => out.push_str("null"),
        }
        Ok(())
    }

}
