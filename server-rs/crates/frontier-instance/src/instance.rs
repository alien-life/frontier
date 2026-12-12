//! [`Instance`]: the core plus its features. `handle(now, input) -> outputs`, synchronous, no I/O, no clock reads.

use crate::config::{InstanceConfig, TimeOfDay};
use crate::core::{Core, InstanceInfo};
use crate::feature::{Feature, FeatureSet, InstanceApi, InstanceEvent, InstanceView};
use crate::msg::*;
use crate::timers::TimerId;
use crate::types::{LinkId, Millis};

/// Events a single `handle` call may dispatch before it stops (a feature loop raising events forever is cut, logged).
const EVENT_BUDGET: usize = 10_000;
/// Timers a single wake may fire (a timer re-armed at `now` forever is cut, logged).
const TIMER_BUDGET: usize = 10_000;

pub struct Instance {
    core: Core,
    features: FeatureSet,
}

impl Instance {
    /// A new instance at `now` (its activity clock starts here).
    pub fn new(cfg: InstanceConfig, info: InstanceInfo, now: Millis) -> Instance {
        Instance {
            core: Core::new(cfg, info, now),
            features: FeatureSet::default(),
        }
    }

    /// Register a feature; dispatch order = registration order. Returns its slot.
    pub fn add_feature(&mut self, f: Box<dyn Feature>) -> usize {
        self.features.list.push(f);
        self.features.list.len() - 1
    }

    /// V2's request: the bubbles of the scenario that have a sensor dump (None = all, the default). A real refresh into
    /// another bubble gets no snapshot and changes no authority (the Python's `_snapshot` returned before `Instance.enter` when
    /// the bubble's slot list was missing); logged as an unsent snapshot.
    pub fn set_dumped_bubbles(&mut self, bubbles: Option<Vec<u8>>) {
        self.core.dumped = bubbles;
    }

    /// The launch's `ah_time_of_day` replaced: activityhost._cfg laid the sandbox file's `sandbox.ah_overrides` over the
    /// scenario's settings (LAIR-4). The host sets it once the features are read, before the first member joins; the run-time
    /// override (`InstanceApi::set_time_of_day`, the day cycle) still wins over it, as `tod_override` did.
    pub fn set_time_of_day_setting(&mut self, time_of_day: TimeOfDay) {
        self.core.cfg.time_of_day = time_of_day;
    }

    /// The activity index this link's own 0x06 named (a launch that made or picked this instance), taken at the link's next
    /// `Input::Join`; without it the member gets the instance's `ScenarioInfo.activity_index`.
    pub fn set_join_activity(&mut self, link: LinkId, activity_index: i32) {
        self.core.join_activity.insert(link, activity_index);
    }

    pub fn view(&self) -> InstanceView<'_> {
        InstanceView { core: &self.core }
    }

    /// The earliest timer: the host wakes the instance then with [`Input::Wake`]. None = nothing scheduled (an idle
    /// instance costs nothing).
    pub fn next_wake(&self) -> Option<Millis> {
        self.core.timers.next()
    }

    /// Deterministic for (state, now, input). `now` must not go backwards (an earlier `now` is taken as the last one).
    pub fn handle(&mut self, now: Millis, input: Input) -> Vec<Output> {
        self.core.now = now.max(self.core.now);
        self.core.cause = match &input {
            Input::Join(r) => Some(r.link),
            Input::Client { link, .. } | Input::Closed { link } | Input::Superseded { link } => {
                Some(*link)
            }
            Input::Command(Command::Kick { link }) => Some(*link),
            _ => None,
        };
        match input {
            Input::Join(req) => self.core.on_join(req, &mut self.features),
            Input::Client { link, msg } => self.core.on_client(link, msg, &mut self.features),
            Input::Closed { link } => self.core.leave(link, LeaveReason::Closed),
            Input::Superseded { link } => {
                if self.core.member(link).is_some() {
                    self.core.leave(link, LeaveReason::Superseded);
                    self.core.out.push(Output::Detach {
                        link,
                        reason: LeaveReason::Superseded,
                    });
                }
            }
            Input::Wake => {
                self.dispatch();
                let mut n = 0;
                while let Some(id) = self.core.timers.pop_due(self.core.now) {
                    n += 1;
                    if n > TIMER_BUDGET {
                        self.core.log(
                            LogNote::new("ah_instance")
                                .s("error", "timer budget exceeded in one wake"),
                        );
                        break;
                    }
                    match id {
                        TimerId::Core(t) => {
                            self.core.cause = t.link();
                            self.core.fire(t, &mut self.features)
                        }
                        TimerId::Feature(slot, key) => {
                            self.core.cause = None;
                            self.core
                                .events
                                .push_back((Some(slot), InstanceEvent::Timer { key }));
                        }
                    }
                    self.dispatch();
                }
            }
            Input::Command(cmd) => match cmd {
                Command::Transfer(spec) => {
                    self.core.order_transfer(spec);
                    // an order due now goes out in this call
                    self.fire_due_now();
                }
                Command::TimeOfDay(v) => self.core.set_time_of_day(v),
                Command::Kick { link } => self.core.leave(link, LeaveReason::Kicked),
                Command::Feature { name, args } => {
                    self.core.emit(InstanceEvent::Command { name, args })
                }
            },
        }
        self.dispatch();
        std::mem::take(&mut self.core.out)
    }

    fn fire_due_now(&mut self) {
        let mut n = 0;
        while let Some(id) = self.core.timers.pop_due(self.core.now) {
            n += 1;
            if n > TIMER_BUDGET {
                break;
            }
            match id {
                TimerId::Core(t) => {
                    self.core.cause = t.link();
                    self.core.fire(t, &mut self.features)
                }
                TimerId::Feature(slot, key) => {
                    self.core.cause = None;
                    self.core
                        .events
                        .push_back((Some(slot), InstanceEvent::Timer { key }));
                }
            }
            self.dispatch();
        }
    }

    fn dispatch(&mut self) {
        let mut n = 0;
        while let Some((target, ev)) = self.core.events.pop_front() {
            n += 1;
            if n > EVENT_BUDGET {
                self.core.log(
                    LogNote::new("ah_instance")
                        .s("error", "feature event budget exceeded in one call"),
                );
                self.core.events.clear();
                break;
            }
            for (i, f) in self.features.list.iter_mut().enumerate() {
                if target.is_some_and(|t| t != i) {
                    continue;
                }
                let name = f.name();
                let mut api = InstanceApi {
                    core: &mut self.core,
                    me: i,
                    name,
                };
                f.on_event(&ev, &mut api);
            }
        }
    }

    /// For tests and the adapter's diagnostics.
    #[doc(hidden)]
    pub fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    #[doc(hidden)]
    pub fn core(&self) -> &Core {
        &self.core
    }
}
