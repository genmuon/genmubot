//! Bots the app keeps for itself, apart from the owner's own: the cat so far. Each kind has its
//! own ways in its own module; what they all share is here. They stay out of groups, routines and
//! the market, can't be deleted or made main, and keep who they are, what they remember and their
//! files to themselves.
use super::*;

/// Which kind it is, or None for one of the owner's own.
pub fn kind(c: &Connection, bot: &str) -> rusqlite::Result<Option<&'static str>> {
    Ok(cat::is(c, bot)?.then_some("cat"))
}
pub fn is(c: &Connection, bot: &str) -> rusqlite::Result<bool> {
    Ok(kind(c, bot)?.is_some())
}
/// What only the bot itself may see.
pub fn walled(c: &Connection, bot: &str) -> Result<(), ApiError> {
    if is(c, bot)? {
        return Err(ApiError(StatusCode::NOT_FOUND, "这份内容不对你开放".into()));
    }
    Ok(())
}
