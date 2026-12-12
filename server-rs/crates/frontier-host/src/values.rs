//! frontier-codec [`Value`] <-> frontier-instance [`Record`]: the same tree (offset-keyed structs, lists, ints, reals); the forms the
//! instance does not interpret (a polymorphic member, a type-38 actor command) travel as [`Record::Other`] holding the codec value
//! itself, so the way back is lossless (NOTES_W5 W5-9: "a 1:1 map with Other for Poly / Command").

use std::sync::Arc;

use frontier_codec::Value;
use frontier_instance::{OpaqueValue, PolyRecord, Record};

pub fn record_of(v: &Value) -> Record {
    match v {
        Value::Int(i) => Record::Int(*i),
        Value::Real(f) => Record::Real(*f),
        Value::Struct(m) => Record::Struct(m.iter().map(|(k, x)| (*k, record_of(x))).collect()),
        Value::List(l) => Record::List(l.iter().map(|x| x.as_ref().map(record_of)).collect()),
        Value::Poly {
            definition: Some(h),
            body: Some(b),
        } => Record::poly(h.0, record_of(b)),
        other => Record::Other(OpaqueValue(Arc::new(other.clone()))),
    }
}

pub fn value_of(r: &Record) -> Value {
    match r {
        Record::Int(i) => Value::Int(*i),
        Record::Real(f) => Value::Real(*f),
        Record::Struct(m) => Value::Struct(m.iter().map(|(k, x)| (*k, value_of(x))).collect()),
        Record::List(l) => Value::List(l.iter().map(|x| x.as_ref().map(value_of)).collect()),
        // an opaque value is always one this module made from a codec value; anything else (a feature's own Any) is dropped
        // to an empty struct rather than invented
        Record::Other(o) if o.0.downcast_ref::<PolyRecord>().is_some() => {
            let p =
                o.0.downcast_ref::<PolyRecord>()
                    .map(|p| (p.definition, value_of(&p.body)));
            match p {
                Some((d, b)) => Value::Poly {
                    definition: Some(frontier_codec::Handle(d)),
                    body: Some(Box::new(b)),
                },
                None => Value::empty(),
            }
        }
        Record::Other(o) => {
            o.0.downcast_ref::<Value>()
                .cloned()
                .unwrap_or_else(Value::empty)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontier_codec::Handle;

    #[test]
    fn round_trip_keeps_poly_and_lists() {
        let v = Value::st([
            (0, Value::int(-3)),
            (4, Value::Real(1.25)),
            (8, Value::List(vec![Some(Value::int(1)), None])),
            (
                0x10,
                Value::Poly {
                    definition: Some(Handle(0x8080_0A25)),
                    body: Some(Box::new(Value::st([(0, Value::int(1))]))),
                },
            ),
        ]);
        assert_eq!(value_of(&record_of(&v)), v);
    }
}
