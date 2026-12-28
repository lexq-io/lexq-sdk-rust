//! The values that facts, contexts, and decisions are made of.

use std::collections::{BTreeMap, HashMap, btree_map};
use std::ops::Index;
use std::{fmt, mem, slice, vec};

use crate::decimal::{Decimal, NotFinite};

/// A value of the facts, the contexts, or a decision: what JSON can hold.
///
/// `From` makes one from a `bool`, an integer, an `f32` or `f64`, a [`Decimal`], a string, an
/// [`Option`], a [`Vec`], a slice, an array, an [`Object`], and a map whose keys are strings. `None`
/// becomes [`Null`](Value::Null), which goes out as `null`: LexQ treats a fact that is `null`
/// differently from a fact that is left out. A `Vec<u8>` becomes a list of numbers.
///
/// A set has no conversion. Its order can differ between two calls, and LexQ compares a repeated
/// request with the first one, the order of a list included. So this does not compile:
///
/// ```compile_fail,E0277
/// # use std::collections::HashSet;
/// # let tags = HashSet::from(["new", "gift"]);
/// let value = lexq::Value::from(tags);
/// ```
///
/// Sort a set into a `Vec` instead:
///
/// ```
/// # use std::collections::HashSet;
/// # let tags = HashSet::from(["new", "gift"]);
/// let mut tags = Vec::from_iter(tags);
/// tags.sort();
/// let value = lexq::Value::from(tags);
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Value {
    /// JSON's `null`.
    #[default]
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A number, with every digit it was written with.
    Number(Decimal),
    /// A text.
    String(String),
    /// A list.
    List(Vec<Value>),
    /// A JSON object.
    Object(Object),
    /// A NaN or an infinity. A decision never holds one. A call whose facts or contexts hold one
    /// sends nothing and ends with the fallback, and the error says where the value is.
    NotFinite(NotFinite),
}

impl Value {
    /// Reports whether the value is `null`.
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// Returns the value of a [`Bool`](Value::Bool), and `None` for any other value.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// Returns the number of a [`Number`](Value::Number), and `None` for any other value.
    pub fn as_number(&self) -> Option<&Decimal> {
        match self {
            Value::Number(number) => Some(number),
            _ => None,
        }
    }

    /// Returns the text of a [`String`](Value::String), and `None` for any other value.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(text) => Some(text),
            _ => None,
        }
    }

    /// Returns the elements of a [`List`](Value::List), and `None` for any other value.
    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Value::List(list) => Some(list),
            _ => None,
        }
    }

    /// Returns the object of an [`Object`](Value::Object), and `None` for any other value.
    pub fn as_object(&self) -> Option<&Object> {
        match self {
            Value::Object(object) => Some(object),
            _ => None,
        }
    }

    /// Returns the value under a key of an [`Object`](Value::Object), and `None` when the object
    /// lacks the key or the value is not an object.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_object()?.get(key)
    }
}

macro_rules! from {
    ($($(#[$doc:meta])* $type:ty => $make:expr),* $(,)?) => {$(
        $(#[$doc])*
        impl From<$type> for Value {
            fn from(value: $type) -> Value {
                let make: fn($type) -> Value = $make;
                make(value)
            }
        }
    )*};
}

from! {
    bool => Value::Bool,
    i8 => |number| Value::Number(number.into()),
    i16 => |number| Value::Number(number.into()),
    i32 => |number| Value::Number(number.into()),
    i64 => |number| Value::Number(number.into()),
    i128 => |number| Value::Number(number.into()),
    isize => |number| Value::Number(number.into()),
    u8 => |number| Value::Number(number.into()),
    u16 => |number| Value::Number(number.into()),
    u32 => |number| Value::Number(number.into()),
    u64 => |number| Value::Number(number.into()),
    u128 => |number| Value::Number(number.into()),
    usize => |number| Value::Number(number.into()),
    /// Makes a [`Number`](Value::Number) with the text that [`Decimal`] documents for an `f32`, or
    /// a [`NotFinite`](Value::NotFinite) of a NaN or an infinity.
    f32 => |number| Decimal::try_from(number).map_or_else(Value::NotFinite, Value::Number),
    /// Makes a [`Number`](Value::Number) with the text that [`Decimal`] documents for an `f64`, or
    /// a [`NotFinite`](Value::NotFinite) of a NaN or an infinity. Send an amount that must be exact
    /// as a [`Decimal`].
    f64 => |number| Decimal::try_from(number).map_or_else(Value::NotFinite, Value::Number),
    Decimal => Value::Number,
    &Decimal => |number| Value::Number(number.clone()),
    String => Value::String,
    &String => |text| Value::String(text.clone()),
    &str => |text| Value::String(text.to_owned()),
    Object => Value::Object,
    &Object => |object| Value::Object(object.clone()),
    &Value => |value| value.clone(),
}

/// Makes [`Null`](Value::Null) of `None`.
impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(value: Option<T>) -> Value {
        value.map_or(Value::Null, Into::into)
    }
}

impl<T: Into<Value>> From<Vec<T>> for Value {
    fn from(list: Vec<T>) -> Value {
        Value::List(list.into_iter().map(Into::into).collect())
    }
}

impl<T: Into<Value> + Clone> From<&[T]> for Value {
    fn from(list: &[T]) -> Value {
        Value::List(list.iter().cloned().map(Into::into).collect())
    }
}

impl<T: Into<Value>, const N: usize> From<[T; N]> for Value {
    fn from(list: [T; N]) -> Value {
        Value::List(list.into_iter().map(Into::into).collect())
    }
}

impl<K: Into<String>, V: Into<Value>, S> From<HashMap<K, V, S>> for Value {
    fn from(map: HashMap<K, V, S>) -> Value {
        Value::Object(map.into())
    }
}

impl<K: Into<String>, V: Into<Value>> From<BTreeMap<K, V>> for Value {
    fn from(map: BTreeMap<K, V>) -> Value {
        Value::Object(map.into())
    }
}

/// The most entries that an [`Object`] keeps in a sorted list. Most objects are small, and the
/// node of a [`BTreeMap`] has room for 11 entries even when it holds one.
const FEW: usize = 16;

/// A JSON object: the facts, the contexts, or an object inside them or inside a decision.
///
/// Each key is there once, and the entries are in the order of their keys. The
/// [`facts!`](crate::facts) macro makes one, and so does `From` of a map or of an array of pairs:
///
/// ```
/// use lexq::{Object, facts};
///
/// let facts = facts! { "customerTier": "VIP", "paymentAmount": 150_000 };
/// assert_eq!(facts["customerTier"].as_str(), Some("VIP"));
///
/// let contexts = Object::from([("trafficKey", "customer-1")]);
/// assert_eq!(contexts.len(), 1);
/// ```
#[derive(Clone)]
pub struct Object(Entries);

#[derive(Clone)]
enum Entries {
    /// At most [`FEW`] entries, sorted by key.
    Few(Vec<(String, Value)>),
    Many(BTreeMap<String, Value>),
}

impl Object {
    /// Returns an empty object.
    pub const fn new() -> Object {
        Object(Entries::Few(Vec::new()))
    }

    /// Returns the value under the key.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match &self.0 {
            Entries::Few(few) => search(few, key).ok().map(|at| &few[at].1),
            Entries::Many(many) => many.get(key),
        }
    }

    /// Returns the value under the key, to change it in place.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        match &mut self.0 {
            Entries::Few(few) => search(few, key).ok().map(|at| &mut few[at].1),
            Entries::Many(many) => many.get_mut(key),
        }
    }

    /// Reports whether the object has the key.
    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// Puts a value under the key, and returns the value that was there.
    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<Value>) -> Option<Value> {
        let (key, value) = (key.into(), value.into());
        match &mut self.0 {
            Entries::Few(few) => match search(few, &key) {
                Ok(at) => Some(mem::replace(&mut few[at].1, value)),
                Err(at) if few.len() < FEW => {
                    few.insert(at, (key, value));
                    None
                }
                Err(_) => {
                    let mut many: BTreeMap<_, _> = mem::take(few).into_iter().collect();
                    many.insert(key, value);
                    self.0 = Entries::Many(many);
                    None
                }
            },
            Entries::Many(many) => many.insert(key, value),
        }
    }

    /// Takes the key out, and returns the value that was under it.
    pub fn remove(&mut self, key: &str) -> Option<Value> {
        match &mut self.0 {
            Entries::Few(few) => search(few, key).ok().map(|at| few.remove(at).1),
            Entries::Many(many) => many.remove(key),
        }
    }

    /// Keeps only the entries for which `keep` returns `true`.
    pub fn retain(&mut self, mut keep: impl FnMut(&str, &mut Value) -> bool) {
        match &mut self.0 {
            Entries::Few(few) => few.retain_mut(|(key, value)| keep(key, value)),
            Entries::Many(many) => many.retain(|key, value| keep(key, value)),
        }
    }

    /// Returns how many keys the object has.
    pub fn len(&self) -> usize {
        match &self.0 {
            Entries::Few(few) => few.len(),
            Entries::Many(many) => many.len(),
        }
    }

    /// Reports whether the object has no key.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the keys and their values, in the order of the keys.
    pub fn iter(&self) -> Iter<'_> {
        Iter(match &self.0 {
            Entries::Few(few) => IterOf::Few(few.iter()),
            Entries::Many(many) => IterOf::Many(many.iter()),
        })
    }

    /// Returns the keys in order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.iter().map(|(key, _)| key)
    }

    /// Makes an object of entries in any order. The last value of a repeated key counts.
    pub(crate) fn of(mut entries: Vec<(String, Value)>) -> Object {
        // The sort keeps the order of equal keys, so the last value of a key comes last.
        entries.sort_by(|(a, _), (b, _)| a.cmp(b));
        entries.dedup_by(|later, kept| {
            let repeated = later.0 == kept.0;
            if repeated {
                mem::swap(later, kept);
            }
            repeated
        });
        if entries.len() > FEW {
            return Object(Entries::Many(entries.into_iter().collect()));
        }
        entries.shrink_to_fit();
        Object(Entries::Few(entries))
    }
}

/// Returns where the key is, or where it belongs.
fn search(few: &[(String, Value)], key: &str) -> Result<usize, usize> {
    few.binary_search_by(|(each, _)| each.as_str().cmp(key))
}

impl Default for Object {
    fn default() -> Object {
        Object::new()
    }
}

impl PartialEq for Object {
    fn eq(&self, other: &Object) -> bool {
        self.len() == other.len() && self.iter().eq(other)
    }
}

impl Eq for Object {}

impl fmt::Debug for Object {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self).finish()
    }
}

/// Returns the value under a key, and panics when the object lacks the key.
impl Index<&str> for Object {
    type Output = Value;

    fn index(&self, key: &str) -> &Value {
        self.get(key).unwrap_or_else(|| panic!("the object has no key {key:?}"))
    }
}

/// The last value of a repeated key counts.
impl<K: Into<String>, V: Into<Value>> FromIterator<(K, V)> for Object {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(entries: I) -> Object {
        Object::of(entries.into_iter().map(|(key, value)| (key.into(), value.into())).collect())
    }
}

impl<K: Into<String>, V: Into<Value>> Extend<(K, V)> for Object {
    fn extend<I: IntoIterator<Item = (K, V)>>(&mut self, entries: I) {
        for (key, value) in entries {
            self.insert(key, value);
        }
    }
}

/// The last value of a repeated key counts.
impl<K: Into<String>, V: Into<Value>, const N: usize> From<[(K, V); N]> for Object {
    fn from(entries: [(K, V); N]) -> Object {
        entries.into_iter().collect()
    }
}

impl<K: Into<String>, V: Into<Value>, S> From<HashMap<K, V, S>> for Object {
    fn from(map: HashMap<K, V, S>) -> Object {
        map.into_iter().collect()
    }
}

impl<K: Into<String>, V: Into<Value>> From<BTreeMap<K, V>> for Object {
    fn from(map: BTreeMap<K, V>) -> Object {
        map.into_iter().collect()
    }
}

/// The keys and values of an [`Object`], in the order of the keys.
#[derive(Clone)]
pub struct Iter<'a>(IterOf<'a>);

#[derive(Clone)]
enum IterOf<'a> {
    Few(slice::Iter<'a, (String, Value)>),
    Many(btree_map::Iter<'a, String, Value>),
}

impl<'a> Iterator for Iter<'a> {
    type Item = (&'a str, &'a Value);

    fn next(&mut self) -> Option<(&'a str, &'a Value)> {
        match &mut self.0 {
            IterOf::Few(few) => few.next().map(|(key, value)| (key.as_str(), value)),
            IterOf::Many(many) => many.next().map(|(key, value)| (key.as_str(), value)),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match &self.0 {
            IterOf::Few(few) => few.size_hint(),
            IterOf::Many(many) => many.size_hint(),
        }
    }
}

impl ExactSizeIterator for Iter<'_> {}

impl fmt::Debug for Iter<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.clone()).finish()
    }
}

impl<'a> IntoIterator for &'a Object {
    type Item = (&'a str, &'a Value);
    type IntoIter = Iter<'a>;

    fn into_iter(self) -> Iter<'a> {
        self.iter()
    }
}

/// The keys and values that an [`Object`] held, in the order of the keys.
pub struct IntoIter(IntoIterOf);

enum IntoIterOf {
    Few(vec::IntoIter<(String, Value)>),
    Many(btree_map::IntoIter<String, Value>),
}

impl Iterator for IntoIter {
    type Item = (String, Value);

    fn next(&mut self) -> Option<(String, Value)> {
        match &mut self.0 {
            IntoIterOf::Few(few) => few.next(),
            IntoIterOf::Many(many) => many.next(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match &self.0 {
            IntoIterOf::Few(few) => few.size_hint(),
            IntoIterOf::Many(many) => many.size_hint(),
        }
    }
}

impl ExactSizeIterator for IntoIter {}

impl fmt::Debug for IntoIter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IntoIter").field("len", &self.len()).finish()
    }
}

impl IntoIterator for Object {
    type Item = (String, Value);
    type IntoIter = IntoIter;

    fn into_iter(self) -> IntoIter {
        IntoIter(match self.0 {
            Entries::Few(few) => IntoIterOf::Few(few.into_iter()),
            Entries::Many(many) => IntoIterOf::Many(many.into_iter()),
        })
    }
}

/// Makes an [`Object`] of keys and values, for the facts of a call or for an object inside them.
///
/// A value is anything that a [`Value`] is made of with `From`. A key is a string literal, the name
/// of a constant or variable, or an expression in parentheses. A list whose elements have
/// different types is a `Vec<Value>`. The last value of a repeated key counts.
///
/// ```
/// use lexq::{Decimal, Value, facts};
///
/// let coupon: Option<&str> = None;
/// let facts = facts! {
///     "paymentAmount": "150000.50".parse::<Decimal>()?,
///     "customerTier": "VIP",
///     "couponCode": coupon,
///     "items": [facts! { "sku": "A-1", "quantity": 2 }],
/// };
/// assert_eq!(facts["couponCode"], Value::Null);
/// # Ok::<(), lexq::ParseDecimalError>(())
/// ```
#[macro_export]
macro_rules! facts {
    () => { $crate::Object::new() };
    // The parentheses around a key go, because the compiler would call them unnecessary.
    (@key ($key:expr)) => { ::std::string::String::from($key) };
    (@key $key:expr) => { ::std::string::String::from($key) };
    ($($key:tt : $value:expr),+ $(,)?) => {
        $crate::Object::from([$(($crate::facts!(@key $key), $crate::Value::from($value))),+])
    };
}
