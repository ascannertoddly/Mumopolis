//! Portable Mumopolis logic: identity, group membership, invites, temporary
//! chat and the messages agents exchange (specs 01 and 03).

pub mod chat;
pub mod crypto;
pub mod history;
pub mod identity;
pub mod invite;
pub mod membership;
pub mod rendezvous;
pub mod wire;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("the data is damaged or not from Mumopolis")]
    Malformed,
    #[error("a signature does not match")]
    BadSignature,
    #[error("could not decrypt")]
    Decrypt,
    #[error("too large")]
    TooLarge,
    #[error("not allowed: {0}")]
    NotAllowed(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;
