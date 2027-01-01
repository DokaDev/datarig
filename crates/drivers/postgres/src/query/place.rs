//! `DbCommand::LoadPlace`: where the session stands ([`Place`]), asked with statements that `edit` wrote, each in a
//! read-only transaction of its own, or inside the user's transaction (or a held result's) under a savepoint that is
//! rolled back to after it.

use super::{BEGIN_OWN_READ, Closed, Env, Link, Tx, asked_error, count_undo, end_own, held_start, probe, undone};
use datarig_core::driver::DbError;
use datarig_core::edit::Place;
use std::sync::Arc;
use tokio_postgres::{Client, SimpleQueryMessage, Transaction};

/// The place that the rows of `messages` say, an answer to `ask`.
fn said(ask: &Arc<str>, messages: &[SimpleQueryMessage]) -> Place {
    let facts = messages.iter().filter_map(|m| match m {
        SimpleQueryMessage::Row(r) if r.len() == 2 => Some((r.get(0)?.to_string(), r.get(1).map(str::to_string))),
        _ => None,
    });
    Place::new(ask.clone(), facts)
}

/// Asks while no result is held open.
pub(super) async fn place(
    client: &Client,
    link: &mut Link,
    env: &Env<'_>,
    tx: &mut Tx,
    asks: &[Arc<str>],
) -> Result<Result<Place, DbError>, Closed> {
    if tx.unsure {
        probe(client, link, env, tx).await?;
    }
    // An aborted block takes nothing but its end.
    if tx.unsure || (tx.block && tx.aborted) {
        return Ok(Err(DbError::NotSupported));
    }
    let mut refused = DbError::NotSupported;
    for ask in asks {
        if tx.block {
            // Held all along: a cancel that landed outside of the savepoint would abort the block.
            let Some(_held) = held_start(env, true).await else { return Ok(Err(DbError::Cancelled)) };
            let first = tx.take_first_text(env);
            let text = format!("{first}SAVEPOINT {}; {ask}", env.savepoint);
            let answer = link.guard(Some(env.token), client.simple_query(&text)).await?;
            let back = undone(link, env, &count_undo(env), |q| async move { client.batch_execute(&q).await }).await?;
            if answer.is_err() || back.is_err() {
                probe(client, link, env, tx).await?;
            }
            match answer {
                Ok(_) if env.cancel.asked() => return Ok(Err(DbError::Cancelled)),
                Ok(messages) => return Ok(Ok(said(ask, &messages))),
                Err(e) => refused = asked_error(&e, env.cancel.asked()),
            }
            if tx.aborted || !tx.block {
                return Ok(Err(refused));
            }
        } else {
            let text = format!("{BEGIN_OWN_READ}; {}{ask}; COMMIT", env.path_text());
            match link.guard(Some(env.token), client.simple_query(&text)).await? {
                Ok(messages) => return Ok(Ok(said(ask, &messages))),
                Err(e) => {
                    refused = asked_error(&e, env.cancel.asked());
                    if e.is_closed() {
                        return Ok(Err(refused));
                    }
                    end_own(client, link).await?;
                }
            }
        }
        if refused == DbError::Cancelled {
            break;
        }
    }
    Ok(Err(refused))
}

/// Asks while a result is held open, in its transaction `txn`: the result goes on after it. `block`: it is the
/// user's block.
pub(super) async fn place_in(
    txn: &Transaction<'_>,
    link: &mut Link,
    env: &Env<'_>,
    asks: &[Arc<str>],
    block: bool,
) -> Result<Result<Place, DbError>, Closed> {
    let mut refused = DbError::NotSupported;
    for ask in asks {
        let Some(held) = held_start(env, block).await else { return Ok(Err(DbError::Cancelled)) };
        let text = format!("SAVEPOINT {}; {ask}", env.savepoint);
        let answer = link.guard(Some(env.token), txn.simple_query(&text)).await?;
        let back = undone(link, env, &count_undo(env), |q| async move { txn.batch_execute(&q).await }).await?;
        match answer {
            Ok(_) if held.on() && env.cancel.asked() => return Ok(Err(DbError::Cancelled)),
            Ok(messages) => return Ok(Ok(said(ask, &messages))),
            Err(e) => refused = asked_error(&e, env.cancel.asked()),
        }
        if back.is_err() || refused == DbError::Cancelled {
            break;
        }
    }
    Ok(Err(refused))
}
