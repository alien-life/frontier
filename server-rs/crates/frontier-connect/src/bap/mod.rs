//! BAP: framing ([`frame`]), the link's cryptography ([`crypto`]), sign-in and the message layer ([`signin`]), the gateway's
//! small built-in answers ([`link`]).

pub mod crypto;
pub mod frame;
pub mod link;
pub mod signin;

pub use crypto::{EnvelopeKeys, GcmSession, Side};
pub use frame::{
    build_message, encode_frame, header_length, looks_like_bap, message_name, parse_header,
    parse_inner, response_type_for, BapDecoder, Decoded, Frame, FrameHeader, InnerHeader,
};
pub use signin::{
    Credentials, Hello, Inbound, LinkOutput, OutMessage, ReplyOrder, ReplySource, Role,
    SignInClient, SignInConfig, SignInServer, SignonRegistry,
};
