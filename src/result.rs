//! What a call returns.

use std::fmt;

use crate::decimal::Decimal;
use crate::error::Error;
use crate::value::{Object, Value};

/// Whether a result holds LexQ's decision or the fallback's value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// LexQ made the decision.
    Lexq,
    /// The caller's fallback gave the value.
    Fallback,
}

impl Source {
    /// Returns the name of the source in the LexQ SDK specification: `lexq` or `fallback`.
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Lexq => "lexq",
            Source::Fallback => "fallback",
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

/// LexQ's decision, or the value the fallback returned with the error that sent the call to it.
///
/// Its [`Debug`](fmt::Debug) output holds only the name of the variant with the trace ID or the
/// reason. So a result printed with `{:?}` or `{:#?}`, alone or inside another value, carries no
/// fact.
#[derive(Clone)]
#[must_use = "a result says whether LexQ or the fallback decided"]
pub enum ExecuteResult<T> {
    /// LexQ's decision.
    Decision(Decision),
    /// The call failed, so the fallback decided.
    Fallback {
        /// What the fallback returned.
        value: T,
        /// Why the fallback ran.
        error: Error,
    },
}

impl<T> ExecuteResult<T> {
    /// Returns whether LexQ or the fallback decided.
    pub fn source(&self) -> Source {
        match self {
            ExecuteResult::Decision(_) => Source::Lexq,
            ExecuteResult::Fallback { .. } => Source::Fallback,
        }
    }
}

impl<T> fmt::Debug for ExecuteResult<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExecuteResult::Decision(decision) => f.debug_tuple("Decision").field(decision).finish(),
            ExecuteResult::Fallback { error, .. } => {
                let reason = error.reason();
                f.debug_struct("Fallback").field("reason", &reason).finish_non_exhaustive()
            }
        }
    }
}

/// LexQ's decision.
///
/// The methods return what the Execution API reference shows. [`data`](Decision::data) returns
/// every field LexQ sent, including any that LexQ added later. The method for a layer, the
/// contexts, or a trace list that LexQ left out or sent as `null` returns an empty one. An answer
/// without a `traceId`, an `executedAt`, or a `totalProcessingTimeMs` is not a decision, and the
/// call ends with the fallback.
///
/// Its [`Debug`](fmt::Debug) output holds only the trace ID, because the rest of a decision holds
/// the facts, which a log should not.
#[derive(Clone)]
pub struct Decision {
    data: Object,
    total_processing_time_ms: i64,
}

impl Decision {
    /// Returns the execution's audit handle. Store it with the record the decision applies to.
    pub fn trace_id(&self) -> &str {
        self.text("traceId")
    }

    /// Returns when LexQ made the decision, as LexQ wrote it.
    pub fn executed_at(&self) -> &str {
        self.text("executedAt")
    }

    /// Returns how long LexQ took, in milliseconds.
    pub fn total_processing_time_ms(&self) -> i64 {
        self.total_processing_time_ms
    }

    /// Returns the facts as LexQ received them.
    pub fn input_facts(&self) -> &Object {
        self.object("inputFacts")
    }

    /// Returns the contexts as LexQ received them.
    pub fn input_contexts(&self) -> &Object {
        self.object("inputContexts")
    }

    /// Returns the new value of each fact the request sent that a rule changed.
    pub fn mutated_facts(&self) -> &Object {
        self.object("mutatedFacts")
    }

    /// Returns the keys the request did not send, such as a `SET_FACT` target, and keys that only
    /// describe the decision, such as `paymentAmount__delta`. When a `BLOCK` action ran and the
    /// request did not send `isBlocked`, it holds `isBlocked: true`.
    pub fn generated_variables(&self) -> &Object {
        self.object("generatedVariables")
    }

    /// Returns the rules LexQ evaluated. Each element is a [`Value::Object`] that says whether the
    /// rule matched, and holds the rule's actions, whether or not they ran.
    pub fn execution_traces(&self) -> &[Value] {
        self.list("executionTraces")
    }

    /// Returns why each rule LexQ evaluated fired or did not. Each element is a [`Value::Object`].
    pub fn decision_traces(&self) -> &[Value] {
        self.list("decisionTraces")
    }

    /// Returns every field of LexQ's `data`, under the name LexQ gives it.
    pub fn data(&self) -> &Object {
        &self.data
    }

    /// Turns the decision into LexQ's `data`, with every field.
    pub fn into_data(self) -> Object {
        self.data
    }

    /// Reads the `data` of a 2xx answer with result `SUCCESS`, or says what is wrong with it, in
    /// words that never quote it.
    pub(crate) fn read(data: Object) -> Result<Decision, String> {
        let lacks = |name: &str| {
            let text = data.get(name).and_then(Value::as_str);
            text.is_none_or(str::is_empty)
        };
        if lacks("traceId") {
            return Err("without a traceId".to_owned());
        }
        if lacks("executedAt") {
            return Err("without executedAt".to_owned());
        }
        let time = data.get("totalProcessingTimeMs").and_then(Value::as_number);
        let time = time.ok_or("whose totalProcessingTimeMs is not a number")?;
        let total_processing_time_ms = whole_number(time)?;
        for name in ["inputFacts", "inputContexts", "mutatedFacts", "generatedVariables"] {
            if !matches!(data.get(name), None | Some(Value::Null | Value::Object(_))) {
                return Err(format!("whose {name} is not an object"));
            }
        }
        for name in ["executionTraces", "decisionTraces"] {
            let traces = match data.get(name) {
                None | Some(Value::Null) => continue,
                Some(traces) => traces.as_list(),
            };
            if !traces.is_some_and(|traces| traces.iter().all(|trace| trace.as_object().is_some()))
            {
                return Err(format!("whose {name} is not a list of objects"));
            }
        }
        Ok(Decision { data, total_processing_time_ms })
    }

    // read has checked the types, so each of these finds what it names or an empty value.

    fn text(&self, name: &str) -> &str {
        self.data.get(name).and_then(Value::as_str).unwrap_or_default()
    }

    fn object(&self, name: &str) -> &Object {
        static EMPTY: Object = Object::new();
        self.data.get(name).and_then(Value::as_object).unwrap_or(&EMPTY)
    }

    fn list(&self, name: &str) -> &[Value] {
        self.data.get(name).and_then(Value::as_list).unwrap_or_default()
    }
}

fn whole_number(number: &Decimal) -> Result<i64, &'static str> {
    number
        .try_into()
        .map_err(|_| "whose totalProcessingTimeMs is not a whole number that fits in 64 bits")
}

impl fmt::Debug for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decision").field("trace_id", &self.trace_id()).finish_non_exhaustive()
    }
}
