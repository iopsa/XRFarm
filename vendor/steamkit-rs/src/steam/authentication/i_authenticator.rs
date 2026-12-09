//! The trait for answering Steam Guard prompts during authentication.

use async_trait::async_trait;

use crate::error::SteamError;

/// Answers Steam Guard prompts for `SteamAuthentication`.
#[async_trait]
pub trait IAuthenticator: Send + Sync {
    /// Called when the account needs a code from the authenticator app.
    /// `previous_code_was_incorrect` is `true` if the last code was rejected.
    async fn get_device_code(
        &self,
        previous_code_was_incorrect: bool,
    ) -> Result<String, SteamError>;

    /// Called when the account uses email Steam Guard. `email` is where the
    /// code was sent; `previous_code_was_incorrect` is `true` if the last code
    /// was rejected.
    async fn get_email_code(
        &self,
        email: &str,
        previous_code_was_incorrect: bool,
    ) -> Result<String, SteamError>;

    /// Called when the account has the Steam mobile app and can confirm the
    /// login there. Return `false` to fall back to entering a code.
    async fn accept_device_confirmation(&self) -> Result<bool, SteamError>;

    /// A Guard code the user submitted out of band (e.g. typed into a
    /// panel) while the session is waiting for a device confirmation.
    /// The confirmation wait polls this so a typed code can complete
    /// the logon too — whichever the user does first wins. Default:
    /// no code is ever pending.
    async fn pending_guard_code(&self) -> Option<String> {
        None
    }

    /// Called when a code previously returned by `pending_guard_code`
    /// was rejected by Steam, so the submission can be marked spent
    /// and the rejection surfaced to the user. Default: ignore.
    async fn guard_code_rejected(&self, _code: &str) {}
}
