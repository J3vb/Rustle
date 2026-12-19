//! Run the current account form's sign-in and return its result only to that attempt.

use std::sync::Arc;

use tracing::{info, warn};

use super::{Command, Engine, Event, SetupAttempt};

impl Engine {
    pub(super) async fn setup_result(&self, form: Option<SetupAttempt>, result: Event) {
        let event = match form {
            Some(attempt) => Event::SetupFinished { attempt, result: Box::new(result) },
            None => result,
        };
        let _ = self.events.send(event).await;
    }

    pub(super) fn spawn_setup(self: &Arc<Self>, cmd: Command, form: Option<SetupAttempt>) {
        let attempt = form.clone().unwrap_or_default();
        let number = self.next_setup_attempt();
        let me = self.clone();
        self.spawn_reading(async move {
            let existing = match &cmd {
                Command::SignIn { account, .. } | Command::UseGoogle(account) => Some(*account),
                _ => None,
            };
            let setup = me.setup();
            let work = async {
                match cmd {
                    Command::AddAccount { config, password } => setup.add_inner(config, password, &attempt).await,
                    Command::SignIn { account, password, servers } => {
                        setup
                            .sign_in_inner(account, password, servers, false, Some(&me.setup_lock), &attempt)
                            .await?;
                        Ok(account)
                    }
                    Command::UseGoogle(account) => {
                        setup.sign_in_inner(account, None, None, true, Some(&me.setup_lock), &attempt).await?;
                        Ok(account)
                    }
                    _ => unreachable!("only sign-in commands are dispatched to setup"),
                }
            };
            let Some(result) = attempt.run(work).await else {
                info!("sign-in cancelled");
                return;
            };
            match result {
                Ok(account) if existing.is_some() => {
                    me.forget_connections(account).await;
                    me.stop_watching(account);
                    me.setup_result(form, Event::SignedIn { account }).await;
                    me.hurry_outbox(account, true);
                    me.clone().sync_after_now(account);
                }
                Ok(account) => {
                    me.setup_result(form, Event::AccountAdded { account }).await;
                    me.clone().spawn_sync(account);
                }
                Err(_) if form.is_none() && !me.is_newest_setup_attempt(number) => {
                    info!("an older sign-in attempt ended");
                }
                Err(e) => {
                    warn!(error = %e, "account sign-in failed");
                    me.setup_result(form, Event::AccountSetupFailed { account: existing, error: e.to_string() })
                        .await;
                }
            }
        });
    }
}
