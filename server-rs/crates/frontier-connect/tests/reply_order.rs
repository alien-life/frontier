//! CENT-1 (research/release/NOTES_CENT1.md): the reply order of one link when the services answer out of request order.
//! The client takes a response only for the OLDEST open request of its queue and closes with error 0x12 on anything else
//! (game/BAP_SIGNIN.md 7.1, run H16). On prod, 2026-12-03, 0x18 (BAP control, answered inside the link actor's route) went
//! out before 0x0B (the WorldServer's player actor, a few milliseconds later) whenever a client sent 0x0A and 0x17 in one
//! packet: every such sign-in ended in "centipede".

use frontier_connect::bap::crypto::EnvelopeKeys;
use frontier_connect::bap::signin::{
    ClientEvent, Inbound, LinkOutput, OutMessage, ReplySource, SignInClient, SignInConfig,
    SignInServer, SignonRegistry,
};
use frontier_connect::bap::{BapDecoder, Decoded, Frame};
use frontier_connect::FixedEntropy;

const WS_REQ: u16 = 0x0A;
const ACCT_REQ: u16 = 0x17;
const ECHO_REQ: u16 = 0xFA;

struct Link {
    server: SignInServer,
    client: SignInClient,
    reg: SignonRegistry,
    entropy: FixedEntropy,
}

fn frames(bytes: &[u8]) -> Vec<Frame> {
    BapDecoder::new()
        .push_frames(bytes)
        .into_iter()
        .map(|d| match d {
            Decoded::Frame(f) => f,
            _ => panic!("desync"),
        })
        .collect()
}

impl Link {
    /// A signed-in link (the hello exchange done).
    fn new(cfg: SignInConfig) -> Link {
        let keys = EnvelopeKeys {
            aes_key: [0x31; 16],
            hmac_key: [0x32; 16],
        };
        let mut reg = SignonRegistry::new();
        reg.put(b"tok".to_vec(), keys);
        let mut l = Link {
            server: SignInServer::new(cfg),
            client: SignInClient::new(keys, b"tok".to_vec(), 1),
            reg,
            entropy: FixedEntropy::new(0),
        };
        let hello = l.client.hello();
        let outs = l.feed(&hello);
        let sent = sends(&outs);
        assert_eq!(sent.len(), 1, "the hello reply");
        assert!(matches!(
            l.client.on_frame(&frames(&sent[0])[0]).unwrap(),
            ClientEvent::SignedIn { .. }
        ));
        l
    }

    fn feed(&mut self, bytes: &[u8]) -> Vec<LinkOutput> {
        let mut outs = Vec::new();
        for f in frames(bytes) {
            outs.extend(self.server.on_frame(&f, &self.reg, &mut self.entropy, 0.0));
        }
        outs
    }

    /// The client sends one request; -> what the link hands to the services.
    fn ask(&mut self, msg: u16, payload: &[u8]) -> Inbound {
        let (_, bytes) = self.client.send(msg, payload).unwrap();
        self.feed(&bytes)
            .into_iter()
            .find_map(|o| match o {
                LinkOutput::Message(m) => Some(m),
                _ => None,
            })
            .expect("a message for the services")
    }

    /// The (type, id) of every frame in `outs`, as the client decodes them, in the order they were written.
    fn received(&mut self, outs: &[LinkOutput]) -> Vec<(u16, u32)> {
        sends(outs)
            .iter()
            .flat_map(|b| frames(b))
            .map(|f| match self.client.on_frame(&f).unwrap() {
                ClientEvent::Message { header, .. } => (header.msg, header.id),
                other => panic!("{other:?}"),
            })
            .collect()
    }
}

fn sends(outs: &[LinkOutput]) -> Vec<Vec<u8>> {
    outs.iter()
        .filter_map(|o| match o {
            LinkOutput::Send(b) => Some(b.clone()),
            _ => None,
        })
        .collect()
}

fn notes(outs: &[LinkOutput]) -> Vec<&str> {
    outs.iter()
        .filter_map(|o| match o {
            LinkOutput::Note(n) => Some(n.name),
            _ => None,
        })
        .collect()
}

fn ok(req: &Inbound) -> Vec<OutMessage> {
    vec![OutMessage::ok(&req.header, vec![1, 2, 3])]
}

/// The prod sequence: 0x0A then 0x17 in one packet, 0x17 answered first.
#[test]
fn a_reply_ahead_of_an_earlier_request_waits_for_it() {
    let mut l = Link::new(SignInConfig::default());
    let ws = l.ask(WS_REQ, &[0, 206, 3]);
    let acct = l.ask(ACCT_REQ, &[0, 1, 1, 0xFF, 0, 9, 0xF1, 0, 0, 0, 0, 0x44]);

    let early = l
        .server
        .respond(&acct, &ok(&acct), ReplySource::Builtin, 1.0);
    assert!(sends(&early).is_empty(), "0x18 must not go out before 0x0B");
    assert_eq!(notes(&early), ["bap_reply_parked"]);
    assert_eq!(l.server.parked_since(), Some(1.0));

    let late = l.server.respond(&ws, &ok(&ws), ReplySource::Engine, 1.005);
    assert_eq!(
        l.received(&late),
        [(0x0B, ws.header.id), (0x18, acct.header.id)],
        "request order on the wire"
    );
    let n = notes(&late);
    assert!(
        n.contains(&"bap_reply_unparked") && n.contains(&"bap_reply"),
        "{n:?}"
    );
    assert_eq!(l.server.parked_since(), None);
    assert!(l.server.release_overdue(100.0).is_empty());
}

#[test]
fn answers_in_request_order_go_out_at_once() {
    let mut l = Link::new(SignInConfig::default());
    let ws = l.ask(WS_REQ, &[0, 206, 3]);
    let acct = l.ask(ACCT_REQ, &[0, 1, 1, 0xFF, 0, 9, 0xF1, 0, 0, 0, 0, 0x44]);
    let a = l.server.respond(&ws, &ok(&ws), ReplySource::Engine, 1.0);
    assert_eq!(l.received(&a), [(0x0B, ws.header.id)]);
    let b = l
        .server
        .respond(&acct, &ok(&acct), ReplySource::Builtin, 1.0);
    assert_eq!(l.received(&b), [(0x18, acct.header.id)]);
    for n in notes(&a).into_iter().chain(notes(&b)) {
        assert!(
            !n.starts_with("bap_reply_parked") && n != "bap_reply_unparked",
            "{n}"
        );
    }
}

#[test]
fn three_answered_backwards_go_out_in_request_order() {
    let mut l = Link::new(SignInConfig::default());
    let a = l.ask(WS_REQ, &[0, 206, 3]);
    let b = l.ask(ACCT_REQ, &[0, 1, 0, 0xFF]);
    let c = l.ask(WS_REQ, &[1, 248]);
    assert!(sends(&l.server.respond(&c, &ok(&c), ReplySource::Engine, 1.0)).is_empty());
    assert!(sends(&l.server.respond(&b, &ok(&b), ReplySource::Builtin, 1.1)).is_empty());
    let outs = l.server.respond(&a, &ok(&a), ReplySource::Engine, 1.2);
    assert_eq!(
        l.received(&outs),
        [
            (0x0B, a.header.id),
            (0x18, b.header.id),
            (0x0B, c.header.id)
        ]
    );
}

/// A request no service answers (no answer call at all) must not hold the link's later replies for good.
#[test]
fn a_request_nobody_answers_is_given_up_after_the_wait() {
    let mut l = Link::new(SignInConfig {
        reply_order_wait_s: 2.0,
        ..SignInConfig::default()
    });
    let ws = l.ask(WS_REQ, &[0, 206, 3]);
    let acct = l.ask(ACCT_REQ, &[0, 1, 0, 0xFF]);
    assert!(sends(
        &l.server
            .respond(&acct, &ok(&acct), ReplySource::Builtin, 1.0)
    )
    .is_empty());
    assert!(l.server.release_overdue(2.9).is_empty(), "not due yet");

    let due = l.server.release_overdue(3.0);
    assert_eq!(l.received(&due), [(0x18, acct.header.id)]);
    assert!(notes(&due).contains(&"bap_reply_order_timeout"));
    assert_eq!(l.server.parked_since(), None);

    // the late answer is no longer waited for: it goes out as it comes
    let late = l.server.respond(&ws, &ok(&ws), ReplySource::Engine, 3.5);
    assert_eq!(l.received(&late), [(0x0B, ws.header.id)]);
}

/// The rule that was there before (W1 `ReplyOrder`): a request answered with silence blocks every later reply.
#[test]
fn silence_for_the_oldest_request_still_holds_later_replies() {
    let mut l = Link::new(SignInConfig::default());
    let ws = l.ask(WS_REQ, &[0, 206, 3]);
    let acct = l.ask(ACCT_REQ, &[0, 1, 0, 0xFF]);
    let quiet = l.server.respond(&ws, &[], ReplySource::Unanswered, 1.0);
    assert!(sends(&quiet).is_empty());
    assert!(notes(&quiet).contains(&"bap_request_unanswered"));
    let held = l
        .server
        .respond(&acct, &ok(&acct), ReplySource::Builtin, 1.0);
    assert!(sends(&held).is_empty());
    assert!(
        notes(&held).contains(&"bap_reply_held"),
        "{:?}",
        notes(&held)
    );
    assert_eq!(
        l.server.parked_since(),
        None,
        "held by the old rule, not parked"
    );
}

/// The sign-in requests are the client's other queue: an echo is answered while a WorldServer request is open.
#[test]
fn sign_in_requests_do_not_wait_for_the_application_queue() {
    let mut l = Link::new(SignInConfig::default());
    let ws = l.ask(WS_REQ, &[0, 206, 3]);
    let (echo_id, bytes) = l.client.send(ECHO_REQ, &[]).unwrap();
    let outs = l.feed(&bytes);
    assert_eq!(l.received(&outs), [(ECHO_REQ + 1, echo_id)]);
    let outs = l.server.respond(&ws, &ok(&ws), ReplySource::Engine, 1.0);
    assert_eq!(l.received(&outs), [(0x0B, ws.header.id)]);
}

#[test]
fn ordered_replies_off_sends_as_the_services_answer() {
    let mut l = Link::new(SignInConfig {
        ordered_replies: false,
        ..SignInConfig::default()
    });
    let ws = l.ask(WS_REQ, &[0, 206, 3]);
    let acct = l.ask(ACCT_REQ, &[0, 1, 0, 0xFF]);
    let outs = l
        .server
        .respond(&acct, &ok(&acct), ReplySource::Builtin, 1.0);
    assert_eq!(l.received(&outs), [(0x18, acct.header.id)]);
    let outs = l.server.respond(&ws, &ok(&ws), ReplySource::Engine, 1.0);
    assert_eq!(l.received(&outs), [(0x0B, ws.header.id)]);
}

/// A second answer call for one request (its first already sent) is not ordered again.
#[test]
fn a_second_answer_to_one_request_goes_out_as_before() {
    let mut l = Link::new(SignInConfig::default());
    let ws = l.ask(WS_REQ, &[0, 206, 3]);
    let first = l.server.respond(&ws, &ok(&ws), ReplySource::Engine, 1.0);
    assert_eq!(l.received(&first), [(0x0B, ws.header.id)]);
    let again = l.server.respond(&ws, &ok(&ws), ReplySource::Engine, 1.1);
    assert_eq!(l.received(&again), [(0x0B, ws.header.id)]);
}
