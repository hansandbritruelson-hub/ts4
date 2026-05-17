use super::tracing_descriptor::GcResult;

pub const ALLOCATOR_TRACE_HEADER: &str = "ts4-allocator-trace-v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllocatorTraceType {
    pub id: u64,
    pub debug_name: String,
    pub requested_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AllocatorTraceEvent {
    Allocate {
        tick: usize,
        object_id: u64,
        type_id: u64,
    },
    Free {
        tick: usize,
        object_id: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllocatorTrace {
    pub name: String,
    pub description: String,
    pub active_ticks: usize,
    pub total_ticks: usize,
    pub empty_run_quiescent_ticks: usize,
    pub types: Vec<AllocatorTraceType>,
    pub events: Vec<AllocatorTraceEvent>,
}

impl AllocatorTrace {
    pub fn serialize(&self) -> GcResult<String> {
        self.validate("allocator trace")?;
        if self.name.split_whitespace().count() != 1 {
            return Err("allocator trace name must be one identifier without whitespace".into());
        }

        let mut out = String::new();
        out.push_str(ALLOCATOR_TRACE_HEADER);
        out.push('\n');
        out.push_str(&format!("name {}\n", self.name));
        out.push_str(&format!("description {}\n", self.description));
        out.push_str(&format!("active_ticks {}\n", self.active_ticks));
        out.push_str(&format!("total_ticks {}\n", self.total_ticks));
        out.push_str(&format!(
            "empty_run_quiescent_ticks {}\n",
            self.empty_run_quiescent_ticks
        ));
        for entry in &self.types {
            out.push_str(&format!(
                "type {} {} {}\n",
                entry.id, entry.debug_name, entry.requested_bytes
            ));
        }
        for event in &self.events {
            match event {
                AllocatorTraceEvent::Allocate {
                    tick,
                    object_id,
                    type_id,
                } => out.push_str(&format!("alloc {tick} {object_id} {type_id}\n")),
                AllocatorTraceEvent::Free { tick, object_id } => {
                    out.push_str(&format!("free {tick} {object_id}\n"))
                }
            }
        }
        Ok(out)
    }

    pub fn parse(trace_text: &str, origin_label: &str) -> GcResult<Self> {
        let mut trace = Self {
            name: default_name_from_origin(origin_label),
            description: format!("Allocator telemetry replay from {origin_label}"),
            active_ticks: 0,
            total_ticks: 0,
            empty_run_quiescent_ticks: 0,
            types: Vec::new(),
            events: Vec::new(),
        };

        let mut saw_header = false;
        let mut saw_active_ticks = false;
        let mut saw_total_ticks = false;
        let mut saw_quiescent_ticks = false;

        for (line_index, raw_line) in trace_text.lines().enumerate() {
            let line_number = line_index + 1;
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            let trimmed = trim_copy(line);
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }

            if !saw_header {
                if trimmed != ALLOCATOR_TRACE_HEADER {
                    return Err(format!(
                        "trace {origin_label} is missing the {ALLOCATOR_TRACE_HEADER} header"
                    ));
                }
                saw_header = true;
                continue;
            }

            let fail = |message: &str| -> String {
                format!("trace {origin_label}:{line_number}: {message}")
            };

            let mut fields = trimmed.split_whitespace();
            let record_kind = match fields.next() {
                Some(value) => value,
                None => continue,
            };

            match record_kind {
                "name" => {
                    let name = fields
                        .next()
                        .ok_or_else(|| fail("name requires one identifier"))?;
                    if fields.next().is_some() {
                        return Err(fail("name accepts exactly one identifier"));
                    }
                    trace.name = name.to_string();
                }
                "description" => {
                    let description = trimmed[record_kind.len()..].trim();
                    if description.is_empty() {
                        return Err(fail("description requires text"));
                    }
                    trace.description = description.to_string();
                }
                "active_ticks" => {
                    let value = fields
                        .next()
                        .ok_or_else(|| fail("active_ticks requires a value"))?;
                    if fields.next().is_some() {
                        return Err(fail("active_ticks accepts exactly one value"));
                    }
                    trace.active_ticks = parse_unsigned::<usize>(value, "active_ticks")?;
                    saw_active_ticks = true;
                }
                "total_ticks" => {
                    let value = fields
                        .next()
                        .ok_or_else(|| fail("total_ticks requires a value"))?;
                    if fields.next().is_some() {
                        return Err(fail("total_ticks accepts exactly one value"));
                    }
                    trace.total_ticks = parse_unsigned::<usize>(value, "total_ticks")?;
                    saw_total_ticks = true;
                }
                "empty_run_quiescent_ticks" => {
                    let value = fields
                        .next()
                        .ok_or_else(|| fail("empty_run_quiescent_ticks requires a value"))?;
                    if fields.next().is_some() {
                        return Err(fail("empty_run_quiescent_ticks accepts exactly one value"));
                    }
                    trace.empty_run_quiescent_ticks =
                        parse_unsigned::<usize>(value, "empty_run_quiescent_ticks")?;
                    saw_quiescent_ticks = true;
                }
                "type" => {
                    let id_text = fields
                        .next()
                        .ok_or_else(|| fail("type requires: type_id debug_name requested_bytes"))?;
                    let debug_name = fields
                        .next()
                        .ok_or_else(|| fail("type requires: type_id debug_name requested_bytes"))?;
                    let size_text = fields
                        .next()
                        .ok_or_else(|| fail("type requires: type_id debug_name requested_bytes"))?;
                    if fields.next().is_some() {
                        return Err(fail("type accepts exactly three fields after the keyword"));
                    }

                    trace.types.push(AllocatorTraceType {
                        id: parse_unsigned::<u64>(id_text, "type_id")?,
                        debug_name: debug_name.to_string(),
                        requested_bytes: parse_unsigned::<u64>(size_text, "requested_bytes")?,
                    });
                }
                "alloc" => {
                    let tick_text = fields
                        .next()
                        .ok_or_else(|| fail("alloc requires: tick object_id type_id"))?;
                    let object_text = fields
                        .next()
                        .ok_or_else(|| fail("alloc requires: tick object_id type_id"))?;
                    let type_text = fields
                        .next()
                        .ok_or_else(|| fail("alloc requires: tick object_id type_id"))?;
                    if fields.next().is_some() {
                        return Err(fail("alloc accepts exactly three fields after the keyword"));
                    }
                    trace.events.push(AllocatorTraceEvent::Allocate {
                        tick: parse_unsigned::<usize>(tick_text, "alloc tick")?,
                        object_id: parse_unsigned::<u64>(object_text, "alloc object_id")?,
                        type_id: parse_unsigned::<u64>(type_text, "alloc type_id")?,
                    });
                }
                "free" => {
                    let tick_text = fields
                        .next()
                        .ok_or_else(|| fail("free requires: tick object_id"))?;
                    let object_text = fields
                        .next()
                        .ok_or_else(|| fail("free requires: tick object_id"))?;
                    if fields.next().is_some() {
                        return Err(fail("free accepts exactly two fields after the keyword"));
                    }
                    trace.events.push(AllocatorTraceEvent::Free {
                        tick: parse_unsigned::<usize>(tick_text, "free tick")?,
                        object_id: parse_unsigned::<u64>(object_text, "free object_id")?,
                    });
                }
                _ => return Err(fail("unknown record kind")),
            }
        }

        if !saw_header {
            return Err(format!("trace {origin_label} is empty"));
        }
        if !saw_active_ticks {
            return Err(format!("trace {origin_label} is missing active_ticks"));
        }
        if !saw_total_ticks {
            return Err(format!("trace {origin_label} is missing total_ticks"));
        }
        if !saw_quiescent_ticks {
            return Err(format!(
                "trace {origin_label} is missing empty_run_quiescent_ticks"
            ));
        }

        trace.validate(origin_label)?;
        Ok(trace)
    }

    fn validate(&self, origin_label: &str) -> GcResult<()> {
        if self.types.is_empty() {
            return Err(format!("trace {origin_label} does not declare any types"));
        }
        if self.active_ticks == 0 {
            return Err(format!("trace {origin_label} must have active_ticks > 0"));
        }
        if self.total_ticks < self.active_ticks {
            return Err(format!(
                "trace {origin_label} has total_ticks smaller than active_ticks"
            ));
        }

        let mut seen_type_ids = std::collections::BTreeSet::new();
        for entry in &self.types {
            if !seen_type_ids.insert(entry.id) {
                return Err(format!(
                    "trace {origin_label} declares duplicate type_id {}",
                    entry.id
                ));
            }
        }

        for event in &self.events {
            let (tick, object_id) = match *event {
                AllocatorTraceEvent::Allocate {
                    tick,
                    object_id,
                    type_id,
                } => {
                    if !seen_type_ids.contains(&type_id) {
                        return Err(format!(
                            "trace {origin_label} allocates object {} with unknown type_id {}",
                            object_id, type_id
                        ));
                    }
                    (tick, object_id)
                }
                AllocatorTraceEvent::Free { tick, object_id } => (tick, object_id),
            };
            if tick >= self.total_ticks {
                return Err(format!(
                    "trace {origin_label} contains an event for object {} beyond total_ticks",
                    object_id
                ));
            }
        }

        Ok(())
    }
}

fn trim_copy(text: &str) -> String {
    text.trim().to_string()
}

fn default_name_from_origin(origin_label: &str) -> String {
    match origin_label.rfind(|ch| ch == '/' || ch == '\\') {
        Some(index) => origin_label[index + 1..].to_string(),
        None => origin_label.to_string(),
    }
}

fn parse_unsigned<T>(text: &str, field_name: &str) -> GcResult<T>
where
    T: TryFrom<u64>,
{
    let token = trim_copy(text);
    if token.is_empty() {
        return Err(format!("{field_name} is missing"));
    }

    let mut value: u128 = 0;
    for (index, ch) in token.char_indices() {
        if !ch.is_ascii_digit() {
            if index == 0 {
                return Err(format!("invalid numeric value for {field_name}"));
            }
            return Err(format!("invalid trailing characters in {field_name}"));
        }
        value = value
            .checked_mul(10)
            .and_then(|v| v.checked_add((ch as u8 - b'0') as u128))
            .ok_or_else(|| format!("{field_name} exceeds supported range"))?;
    }

    let as_u64 =
        u64::try_from(value).map_err(|_| format!("{field_name} exceeds supported range"))?;
    T::try_from(as_u64).map_err(|_| format!("{field_name} exceeds supported range"))
}

#[cfg(test)]
mod tests {
    use super::{AllocatorTrace, AllocatorTraceEvent, AllocatorTraceType};

    #[test]
    fn trace_text_roundtrip_preserves_types_and_events() -> Result<(), String> {
        let trace = AllocatorTrace {
            name: "live-old-space".to_string(),
            description: "Old-space replay".to_string(),
            active_ticks: 4,
            total_ticks: 7,
            empty_run_quiescent_ticks: 2,
            types: vec![
                AllocatorTraceType {
                    id: 0,
                    debug_name: "Closure48".to_string(),
                    requested_bytes: 48,
                },
                AllocatorTraceType {
                    id: 1,
                    debug_name: "Task152".to_string(),
                    requested_bytes: 152,
                },
            ],
            events: vec![
                AllocatorTraceEvent::Allocate {
                    tick: 0,
                    object_id: 1,
                    type_id: 0,
                },
                AllocatorTraceEvent::Allocate {
                    tick: 1,
                    object_id: 2,
                    type_id: 1,
                },
                AllocatorTraceEvent::Free {
                    tick: 4,
                    object_id: 1,
                },
                AllocatorTraceEvent::Free {
                    tick: 6,
                    object_id: 2,
                },
            ],
        };

        let parsed = AllocatorTrace::parse(&trace.serialize()?, "roundtrip.trace")?;
        assert_eq!(parsed, trace);
        Ok(())
    }

    #[test]
    fn parse_rejects_unknown_type_ids() {
        let error = AllocatorTrace::parse(
            "ts4-allocator-trace-v1\nname bad\ndescription bad\nactive_ticks 1\ntotal_ticks 2\nempty_run_quiescent_ticks 1\ntype 0 Foo 48\nalloc 0 1 9\n",
            "bad.trace",
        )
        .expect_err("unknown type ids should be rejected");
        assert!(error.contains("unknown type_id 9"));
    }

    #[test]
    fn serialize_rejects_whitespace_in_name() {
        let error = AllocatorTrace {
            name: "not allowed".to_string(),
            description: "bad".to_string(),
            active_ticks: 1,
            total_ticks: 2,
            empty_run_quiescent_ticks: 1,
            types: vec![AllocatorTraceType {
                id: 0,
                debug_name: "Foo".to_string(),
                requested_bytes: 16,
            }],
            events: vec![AllocatorTraceEvent::Allocate {
                tick: 0,
                object_id: 1,
                type_id: 0,
            }],
        }
        .serialize()
        .expect_err("whitespace in trace names should be rejected");
        assert!(error.contains("one identifier"));
    }
}
