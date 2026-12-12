//! frontier-actor behaviour on tokio's paused clock: ordering, timers, mailbox policies, supervision, bus, metrics.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use frontier_actor::*;
use tokio::time::{advance, sleep, Instant};

type Log = Arc<Mutex<Vec<String>>>;

fn log() -> Log {
    Arc::new(Mutex::new(Vec::new()))
}
fn seen(l: &Log) -> Vec<String> {
    l.lock().unwrap().clone()
}

#[derive(Debug)]
enum M {
    Note(String),
    After(u64, String),
    Cancel(String),
    Panic,
    Stop,
    Spin(Duration),
}

struct Rec {
    log: Log,
    keys: std::collections::HashMap<String, TimerKey>,
}

impl Actor for Rec {
    type Msg = M;
    fn started(&mut self, _ctx: &mut Ctx<Self>) {
        self.log.lock().unwrap().push("started".into());
    }
    fn handle(&mut self, msg: M, ctx: &mut Ctx<Self>) {
        match msg {
            M::Note(s) => self.log.lock().unwrap().push(s),
            M::After(ms, s) => {
                let k = ctx.schedule_after(Duration::from_millis(ms), M::Note(s.clone()));
                self.keys.insert(s, k);
            }
            M::Cancel(s) => {
                if let Some(k) = self.keys.remove(&s) {
                    assert!(ctx.cancel(k));
                }
            }
            M::Panic => panic!("boom in handle"),
            M::Stop => ctx.stop(),
            M::Spin(d) => std::thread::sleep(d),
        }
    }
    fn stopped(&mut self, why: &Exit) {
        self.log.lock().unwrap().push(format!("stopped:{why}"));
    }
}

fn rec(l: &Log, cap: usize) -> (Addr<Rec>, ExitHandle) {
    spawn(
        Rec {
            log: l.clone(),
            keys: Default::default(),
        },
        MailboxOpts::new("rec", cap),
    )
}

async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn messages_in_send_order() {
    let l = log();
    let (a, _e) = rec(&l, 1000);
    for i in 0..500 {
        a.try_send(M::Note(i.to_string())).unwrap();
    }
    settle().await;
    sleep(Duration::from_millis(1)).await;
    let got = seen(&l);
    assert_eq!(got[0], "started");
    let want: Vec<String> = (0..500).map(|i| i.to_string()).collect();
    assert_eq!(&got[1..], &want[..]);
}

#[tokio::test(start_paused = true)]
async fn timers_fire_in_deadline_order_and_cancelled_never_fires() {
    let l = log();
    let (a, _e) = rec(&l, 16);
    a.try_send(M::After(30, "t30".into())).unwrap();
    a.try_send(M::After(10, "t10a".into())).unwrap();
    a.try_send(M::After(20, "t20".into())).unwrap();
    a.try_send(M::After(10, "t10b".into())).unwrap();
    a.try_send(M::After(25, "t25".into())).unwrap();
    a.try_send(M::Cancel("t25".into())).unwrap();
    settle().await;
    assert_eq!(seen(&l), ["started"]);
    advance(Duration::from_millis(10)).await;
    settle().await;
    assert_eq!(seen(&l), ["started", "t10a", "t10b"]);
    advance(Duration::from_millis(100)).await;
    settle().await;
    assert_eq!(seen(&l), ["started", "t10a", "t10b", "t20", "t30"]);
}

#[tokio::test(start_paused = true)]
async fn full_then_closed() {
    let l = log();
    let (a, mut e) = rec(&l, 2);
    // the actor's task has not run yet (current-thread runtime): the mailbox fills
    a.try_send(M::Note("1".into())).unwrap();
    a.try_send(M::Note("2".into())).unwrap();
    match a.try_send(M::Note("3".into())) {
        Err(SendError::Full(M::Note(s))) => assert_eq!(s, "3"),
        other => panic!("expected Full, got {other:?}"),
    }
    assert_eq!(a.metrics().sends_refused_full, 1);
    assert_eq!(a.metrics().mailbox_high_water, 2);
    // send().await waits for room instead
    let a2 = a.clone();
    let waiter = tokio::spawn(async move { a2.send(M::Note("3".into())).await.is_ok() });
    settle().await;
    assert!(waiter.await.unwrap());
    a.try_send(M::Stop).unwrap();
    assert_eq!(e.wait().await, Exit::Stopped);
    assert!(matches!(
        a.try_send(M::Note("late".into())),
        Err(SendError::Closed(_))
    ));
    assert_eq!(seen(&l), ["started", "1", "2", "3", "stopped:stopped"]);
}

#[tokio::test(start_paused = true)]
async fn panic_ends_only_that_actor_and_tells_the_supervisor() {
    let notices: Arc<Mutex<Vec<ExitNotice>>> = Arc::default();
    let n2 = notices.clone();
    let sup = Recipient::from_fn("sup", move |n: ExitNotice| {
        n2.lock().unwrap().push(n);
        Ok(())
    });
    let l1 = log();
    let l2 = log();
    let (bad, mut bad_exit) = spawn(
        Rec {
            log: l1.clone(),
            keys: Default::default(),
        },
        MailboxOpts::new("bad", 8).supervised_by(sup.clone()),
    );
    let (good, _good_exit) = spawn(
        Rec {
            log: l2.clone(),
            keys: Default::default(),
        },
        MailboxOpts::new("good", 8),
    );
    bad.try_send(M::Panic).unwrap();
    bad.try_send(M::Note("never".into())).unwrap();
    assert_eq!(
        bad_exit.wait().await,
        Exit::Panicked("boom in handle".into())
    );
    good.try_send(M::Note("alive".into())).unwrap();
    settle().await;
    assert_eq!(seen(&l2), ["started", "alive"]);
    assert_eq!(seen(&l1), ["started", "stopped:panicked: boom in handle"]);
    let n = notices.lock().unwrap();
    assert_eq!(n.len(), 1);
    assert_eq!(&*n[0].name, "bad");
    assert_eq!(n[0].exit, Exit::Panicked("boom in handle".into()));
    assert!(bad.is_closed());
}

#[tokio::test(start_paused = true)]
async fn kill_bypasses_a_full_mailbox_and_dropping_every_addr_closes() {
    let l = log();
    let (a, mut e) = rec(&l, 1);
    a.try_send(M::Note("x".into())).unwrap();
    assert!(a.try_send(M::Note("y".into())).is_err());
    a.kill("link mailbox full");
    assert_eq!(e.wait().await, Exit::Killed("link mailbox full".into()));

    let l2 = log();
    let (b, mut e2) = rec(&l2, 4);
    b.try_send(M::After(1000, "pending".into())).unwrap();
    settle().await;
    drop(b);
    assert_eq!(e2.wait().await, Exit::MailboxClosed);
    assert_eq!(seen(&l2), ["started", "stopped:mailbox closed"]);
}

#[tokio::test(start_paused = true)]
async fn metrics_count_handled_timers_and_handle_time() {
    let l = log();
    let (a, _e) = rec(&l, 64);
    for _ in 0..10 {
        a.try_send(M::Note("n".into())).unwrap();
    }
    a.try_send(M::After(5, "t".into())).unwrap();
    a.try_send(M::Spin(Duration::from_millis(3))).unwrap();
    settle().await;
    advance(Duration::from_millis(10)).await;
    settle().await;
    let m = a.metrics();
    assert_eq!(m.handled, 13);
    assert_eq!(m.timers_fired, 1);
    assert_eq!(m.mailbox_high_water, 12);
    assert!(m.handle_time_max >= Duration::from_millis(3), "{m:?}");
    assert!(m.handle_time_sum >= m.handle_time_max);
    let w = a.take_metrics_window();
    assert_eq!(w.handled, 13);
    let after = a.metrics();
    assert_eq!(after.mailbox_high_water, 0);
    assert_eq!(after.handle_time_max, Duration::ZERO);
}

#[derive(Clone, Debug, PartialEq)]
struct Ev(u32);

struct Sink {
    got: Arc<Mutex<Vec<u32>>>,
}
impl Actor for Sink {
    type Msg = Ev;
    fn handle(&mut self, e: Ev, _ctx: &mut Ctx<Self>) {
        self.got.lock().unwrap().push(e.0);
    }
}

#[tokio::test(start_paused = true)]
async fn bus_fans_out_counts_drops_and_removes_ended() {
    let bus: EventBus<Ev> = EventBus::new();
    let fast: Arc<Mutex<Vec<u32>>> = Arc::default();
    let even: Arc<Mutex<Vec<u32>>> = Arc::default();
    let (fa, _) = spawn(Sink { got: fast.clone() }, MailboxOpts::new("fast", 100));
    let (ea, _) = spawn(Sink { got: even.clone() }, MailboxOpts::new("even", 100));
    let (sa, mut se) = spawn(
        Sink {
            got: Arc::default(),
        },
        MailboxOpts::new("small", 2),
    );
    let s_fast = bus.subscribe(fa.recipient());
    let s_even = bus.subscribe_filtered(ea.recipient(), |e: &Ev| e.0 % 2 == 0);
    let s_small = bus.subscribe(sa.recipient());
    // nobody runs between these publishes: "small" fills after 2
    let t0 = Instant::now();
    for i in 0..10 {
        bus.publish(Ev(i));
    }
    assert!(Instant::now() == t0, "publish must not wait");
    settle().await;
    assert_eq!(*fast.lock().unwrap(), (0..10).collect::<Vec<_>>());
    assert_eq!(*even.lock().unwrap(), vec![0, 2, 4, 6, 8]);
    assert_eq!((s_fast.delivered(), s_fast.dropped()), (10, 0));
    assert_eq!((s_even.delivered(), s_even.dropped()), (5, 0));
    assert_eq!((s_small.delivered(), s_small.dropped()), (2, 8));
    sa.kill("gone");
    se.wait().await;
    let r = bus.publish(Ev(10));
    assert_eq!(
        r,
        PublishReport {
            delivered: 2,
            dropped: 0,
            removed: 1
        }
    );
    assert_eq!(bus.subscribers(), 2);
    let stats = bus.stats();
    assert_eq!(
        stats.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        ["fast", "even"]
    );
}

struct Pinger {
    log: Log,
    n: u32,
}
impl Actor for Pinger {
    type Msg = u32;
    fn started(&mut self, ctx: &mut Ctx<Self>) {
        ctx.schedule_after(Duration::from_secs(1), 0);
    }
    fn handle(&mut self, k: u32, ctx: &mut Ctx<Self>) {
        self.log.lock().unwrap().push(format!("{k}@{}", self.n));
        self.n += 1;
        if self.n < 3 {
            ctx.schedule_after(Duration::from_secs(1), k + 1);
        }
        if let Some(me) = ctx.addr() {
            assert_eq!(me.name(), "pinger");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_idle_actor_wakes_only_for_its_timers() {
    let l = log();
    let (a, _e) = spawn(
        Pinger {
            log: l.clone(),
            n: 0,
        },
        MailboxOpts::new("pinger", 4),
    );
    sleep(Duration::from_millis(3500)).await;
    assert_eq!(seen(&l), ["0@0", "1@1", "2@2"]);
    assert_eq!(a.metrics().handled, 3);
    sleep(Duration::from_secs(60)).await;
    assert_eq!(a.metrics().handled, 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_actor_does_not_delay_another() {
    let slow_log = log();
    let fast_log = log();
    let (slow, _) = rec(&slow_log, 16);
    let (fast, _) = rec(&fast_log, 16);
    slow.try_send(M::Spin(Duration::from_millis(300))).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let t0 = std::time::Instant::now();
    fast.try_send(M::Note("quick".into())).unwrap();
    while seen(&fast_log).len() < 2 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert!(
        t0.elapsed() < Duration::from_millis(100),
        "fast actor waited {:?}",
        t0.elapsed()
    );
}

/// The InstanceActor shape: a pure state machine with its own next_wake, one runtime timer re-armed after every handle.
struct Wakeful {
    wants: Vec<u64>, // pending deadlines in ms from t0 (the "instance" timer queue)
    t0: Instant,
    slot: WakeSlot,
    log: Log,
}
enum W {
    Add(u64),
    Remove(u64),
    Wake,
}
impl Actor for Wakeful {
    type Msg = W;
    fn handle(&mut self, m: W, ctx: &mut Ctx<Self>) {
        match m {
            W::Add(ms) => self.wants.push(ms),
            W::Remove(ms) => self.wants.retain(|w| *w != ms),
            W::Wake => {
                self.slot.fired();
                let now = ctx.now().duration_since(self.t0).as_millis() as u64;
                let (due, rest): (Vec<u64>, Vec<u64>) = self.wants.iter().partition(|w| **w <= now);
                self.wants = rest;
                for d in due {
                    self.log.lock().unwrap().push(format!("wake{d}@{now}"));
                }
            }
        }
        let next = self
            .wants
            .iter()
            .min()
            .map(|ms| self.t0 + Duration::from_millis(*ms));
        self.slot.rearm(ctx, next, || W::Wake);
        assert!(ctx.timers_pending() <= 1, "exactly one runtime timer");
    }
}

#[tokio::test(start_paused = true)]
async fn wake_slot_follows_next_wake_earlier_later_and_none() {
    let l = log();
    let t0 = Instant::now();
    let (a, _e) = spawn(
        Wakeful {
            wants: vec![],
            t0,
            slot: WakeSlot::new(),
            log: l.clone(),
        },
        MailboxOpts::new("inst", 16),
    );
    a.try_send(W::Add(100)).unwrap();
    a.try_send(W::Add(50)).unwrap(); // earlier
    a.try_send(W::Add(300)).unwrap();
    a.try_send(W::Remove(50)).unwrap(); // later again
    settle().await;
    sleep(Duration::from_millis(120)).await;
    assert_eq!(seen(&l), ["wake100@100"]);
    a.try_send(W::Remove(300)).unwrap(); // none
    settle().await;
    sleep(Duration::from_millis(500)).await;
    assert_eq!(seen(&l), ["wake100@100"]);
    assert_eq!(a.metrics().timers_fired, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn placements_run_actors_elsewhere() {
    let l = log();
    let (a, mut e) = spawn(
        Rec {
            log: l.clone(),
            keys: Default::default(),
        },
        MailboxOpts::new("own", 8).placed(Placement::OwnThread),
    );
    a.try_send(M::After(20, "timer".into())).unwrap();
    a.try_send(M::Note("x".into())).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    a.try_send(M::Stop).unwrap();
    assert_eq!(e.wait().await, Exit::Stopped);
    assert_eq!(seen(&l), ["started", "x", "timer", "stopped:stopped"]);

    let other = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let l2 = log();
    let (b, mut e2) = spawn(
        Rec {
            log: l2.clone(),
            keys: Default::default(),
        },
        MailboxOpts::new("rt", 8).placed(Placement::Runtime(other.handle().clone())),
    );
    b.try_send(M::Note("y".into())).unwrap();
    b.try_send(M::Stop).unwrap();
    assert_eq!(e2.wait().await, Exit::Stopped);
    assert_eq!(seen(&l2), ["started", "y", "stopped:stopped"]);
    other.shutdown_background();
}
