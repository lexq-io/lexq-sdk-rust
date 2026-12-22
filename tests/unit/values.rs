//! The values and the objects that facts are made of.

use std::collections::{BTreeMap, HashMap};

use crate::{Decimal, NotFinite, Object, Value, facts};

fn number(text: &str) -> Value {
    Value::Number(text.parse().unwrap())
}

#[test]
fn values_from_rust_types() {
    let decimal: Decimal = "1.50".parse().unwrap();
    let text = "s".to_owned();
    let object = facts! { "a": 1 };
    for (value, want) in [
        (true.into(), Value::Bool(true)),
        ((-8i8).into(), number("-8")),
        (16i16.into(), number("16")),
        ((-32i32).into(), number("-32")),
        (64i64.into(), number("64")),
        (i128::MIN.into(), number("-170141183460469231731687303715884105728")),
        (1isize.into(), number("1")),
        (8u8.into(), number("8")),
        (16u16.into(), number("16")),
        (32u32.into(), number("32")),
        (u64::MAX.into(), number("18446744073709551615")),
        (u128::MAX.into(), number("340282366920938463463374607431768211455")),
        (1usize.into(), number("1")),
        (0.1f32.into(), number("0.1")),
        (0.1f64.into(), number("0.1")),
        (f64::NAN.into(), Value::NotFinite(NotFinite::Nan)),
        (f32::NEG_INFINITY.into(), Value::NotFinite(NotFinite::NegativeInfinity)),
        ((&decimal).into(), number("1.50")),
        (decimal.into(), number("1.50")),
        ("s".into(), Value::String("s".to_owned())),
        ((&text).into(), Value::String("s".to_owned())),
        (text.into(), Value::String("s".to_owned())),
        (None::<i32>.into(), Value::Null),
        (Some("s").into(), Value::String("s".to_owned())),
        (vec![1u8, 2].into(), Value::List(vec![number("1"), number("2")])),
        ([1, 2].as_slice().into(), Value::List(vec![number("1"), number("2")])),
        ([Some(1), None].into(), Value::List(vec![number("1"), Value::Null])),
        ((&object).into(), Value::Object(object.clone())),
        ((&Value::Null).into(), Value::Null),
        (HashMap::from([("a", 1)]).into(), Value::Object(object.clone())),
        (BTreeMap::from([("a".to_owned(), 1)]).into(), Value::Object(object.clone())),
        (Value::default(), Value::Null),
    ] {
        let _: &Value = &value;
        assert_eq!((format!("{value:?}"), &value), (format!("{want:?}"), &want));
    }
}

#[test]
fn what_a_value_holds() {
    let object = facts! { "a": 1 };
    let list = vec![Value::Null];
    let decimal = Decimal::from(1);
    for (value, is) in [
        (Value::Null, "null"),
        (true.into(), "bool"),
        (1.into(), "number"),
        ("s".into(), "text"),
        (list.clone().into(), "list"),
        (object.clone().into(), "object"),
        (f64::NAN.into(), ""),
    ] {
        assert_eq!(value.is_null(), is == "null");
        assert_eq!(value.as_bool(), (is == "bool").then_some(true));
        assert_eq!(value.as_number(), (is == "number").then_some(&decimal));
        assert_eq!(value.as_str(), (is == "text").then_some("s"));
        assert_eq!(value.as_list(), (is == "list").then_some(list.as_slice()));
        assert_eq!(value.as_object(), (is == "object").then_some(&object));
        assert_eq!(value.get("a"), (is == "object").then_some(&number("1")));
        assert_eq!(value.get("b"), None);
    }
}

#[test]
fn the_facts_macro() {
    let name = "tier";
    let object = facts! {
        "amount": "1.50".parse::<Decimal>().unwrap(),
        name: "VIP",
        (format!("{name}__old")): None::<&str>,
        "nested": facts! { "list": [1, 2] },
        "amount": 2,
    };
    assert_eq!(
        format!("{object:?}"),
        r#"{"amount": Number(2), "nested": Object({"list": List([Number(1), Number(2)])}), "tier": String("VIP"), "tier__old": Null}"#
    );
    assert_eq!(facts! {}, Object::new());
}

#[test]
fn the_last_value_of_a_repeated_key_counts() {
    let want = facts! { "a": 3, "b": 2 };
    let pairs = [("a", 1), ("b", 2), ("a", 3)];
    assert_eq!(Object::from(pairs), want);
    assert_eq!(pairs.into_iter().collect::<Object>(), want);
    let mut object = facts! { "a": 0 };
    object.extend(pairs);
    assert_eq!(object, want);
}

#[test]
#[should_panic(expected = r#"the object has no key "b""#)]
fn an_index_that_the_object_lacks() {
    _ = &facts! { "a": 1 }["b"];
}

/// Checks everything that reads an object against a map of the standard library.
fn check(object: &Object, model: &BTreeMap<String, i32>) {
    assert_eq!((object.len(), object.is_empty()), (model.len(), model.is_empty()));
    let entries: Vec<(String, Value)> =
        model.iter().map(|(key, value)| (key.clone(), (*value).into())).collect();
    let borrowed = object.iter().map(|(key, value)| (key.to_owned(), value.clone()));
    assert_eq!((borrowed.len(), borrowed.collect::<Vec<_>>()), (entries.len(), entries.clone()));
    assert_eq!(object.clone().into_iter().len(), entries.len());
    assert_eq!(object.clone().into_iter().collect::<Vec<_>>(), entries);
    assert!(object.keys().eq(model.keys()));
    assert_eq!(&entries.into_iter().rev().collect::<Object>(), object);
}

#[test]
fn an_object_works_as_a_map_does_at_every_size() {
    let mut seed = 1u64;
    let mut below = |end: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % end
    };
    let (mut largest, mut shrank) = (0, 0);
    for keys in [4, 24, 60] {
        let (mut object, mut model) = (Object::new(), BTreeMap::new());
        for step in 0..3000 {
            let key = below(keys).to_string();
            match below(6) {
                0..3 => {
                    let old = model.insert(key.clone(), step).map(Value::from);
                    assert_eq!(object.insert(key, step), old);
                }
                3 => assert_eq!(object.remove(&key), model.remove(&key).map(Value::from)),
                4 => {
                    if let Some(value) = object.get_mut(&key) {
                        *value = (-step).into();
                    }
                    model.entry(key).and_modify(|value| *value = -step);
                }
                _ if step % 50 == 0 => {
                    object.retain(|key, _| key.len() == 1);
                    model.retain(|key, _| key.len() == 1);
                }
                _ => {
                    assert_eq!(object.contains_key(&key), model.contains_key(&key));
                    assert_eq!(
                        object.get(&key),
                        model.get(&key).copied().map(Value::from).as_ref()
                    );
                }
            }
            check(&object, &model);
            largest = largest.max(model.len());
            shrank += usize::from(largest > 16 && model.len() < 16);
        }
    }
    assert!(
        largest > 40 && shrank > 100,
        "the largest had {largest} keys, and {shrank} had shrunk"
    );
}

#[test]
fn objects_are_equal_when_their_entries_are() {
    let object = facts! { "a": "1.0".parse::<Decimal>().unwrap() };
    assert_eq!(object, facts! { "a": 1 });
    for other in [facts! { "a": 2 }, facts! { "b": 1 }, facts! {}, facts! { "a": 1, "b": 1 }] {
        assert_ne!(object, other);
        assert_ne!(other, object);
    }
}

#[test]
fn the_debug_output_of_the_iterators() {
    let object = facts! { "a": 1 };
    assert_eq!(format!("{:?}", object.iter()), r#"{"a": Number(1)}"#);
    assert_eq!(format!("{:?}", object.into_iter()), "IntoIter { len: 1 }");
}
