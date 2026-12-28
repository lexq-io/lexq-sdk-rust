use std::env;

use lexq::{ArgumentError, Client, Decimal, ExecuteResult, Value, facts};

/// Returns what to charge for an order, and whether a rule blocked it.
pub async fn charge(
    client: &Client,
    group_id: &str,
    order_id: &str,
    customer_key: &str,
    amount: Decimal,
) -> Result<(Decimal, bool), ArgumentError> {
    let facts = facts! { "paymentAmount": &amount, "customerTier": "VIP" };
    let result = client
        // The closure says what your service does when the call fails: here, charge the full amount.
        .execute(group_id, facts, |_error| amount.clone())
        // A/B routing reads trafficKey from the contexts. In the facts it is ignored.
        // Make it a surrogate key or a keyed hash, never an email address or a phone number.
        // Send it as a string: as JSON numbers, 109 and 109.0 can get different versions.
        .contexts(facts! { "trafficKey": customer_key })
        .idempotency_key(format!("checkout-{order_id}"))
        // An error here means that an argument is out of range.
        .await?;

    let decision = match result {
        ExecuteResult::Decision(decision) => decision,
        // value is what the fallback returned, and error says why the call failed.
        ExecuteResult::Fallback { value, error: _ } => return Ok((value, false)),
    };
    // Store decision.trace_id() with the order.
    // A rule that changed paymentAmount put the new value in mutated_facts.
    let changed = decision.mutated_facts().get("paymentAmount").and_then(Value::as_number);
    let amount = changed.unwrap_or(&amount).clone();
    // A BLOCK action does not fail the call. It sets isBlocked: true in one of the layers.
    let layers = [decision.generated_variables(), decision.mutated_facts(), decision.input_facts()];
    let is_blocked = |value: &Value| value.as_bool() == Some(true);
    let blocked = layers.iter().any(|layer| layer.get("isBlocked").is_some_and(is_blocked));
    // decision.decision_traces() says why each rule LexQ evaluated fired or did not.
    Ok((amount, blocked))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Create one client and share it: its circuit breaker and connections belong to it.
    let client = Client::new(env::var("LEXQ_API_KEY")?)?;

    let amount = "150000".parse()?;
    let (amount, blocked) = charge(&client, "your-group-id", "42", "customer-key", amount).await?;
    println!("charge {amount}, blocked: {blocked}");
    Ok(())
}
