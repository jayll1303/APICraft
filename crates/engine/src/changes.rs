//! What a run changes in the variables of its session.
//!
//! A stream can stay open for an hour while a person or other runs change the same session. So a
//! run hands back only what its own scripts set, with the time they did, and the session takes in
//! what nobody changed later:
//!
//! - What a person set or removed while the run was open stays, and the run says so in its log.
//! - Of two runs, the value set last stays, whichever run ends last.
//! - Environment values go to the environment the run was started in, or nowhere.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

type Vars = BTreeMap<String, String>;

/// Counts the changes of a session while one collection is open. A new one starts with each
/// collection, so it also tells which runs belong to it.
#[derive(Debug, Clone, Default)]
struct Clock(Arc<AtomicU64>);

impl Clock {
    /// A time later than every one before.
    fn tick(&self) -> u64 {
        self.0.fetch_add(1, Ordering::SeqCst).saturating_add(1)
    }
}

/// When and in which environment a run started.
#[derive(Debug, Clone)]
pub struct RunStart {
    clock: Clock,
    at: u64,
    environment: Option<String>,
    /// The values the environment had for the session.
    values: Vars,
}

/// A variable the scripts of a run set.
#[derive(Debug, Clone)]
struct Assigned {
    key: String,
    value: String,
    at: u64,
}

/// What the scripts of a run set.
#[derive(Debug, Clone)]
pub struct RunChanges {
    start: RunStart,
    runtime: Vec<Assigned>,
    environment: Vec<Assigned>,
}

/// Follows the variables of a run from script to script. Scripts can set variables, not remove
/// them.
pub(crate) struct Recorder {
    start: RunStart,
    /// Runtime and environment variables as last seen, and what was set since the start.
    seen: [Vars; 2],
    assigned: [BTreeMap<String, Assigned>; 2],
}

impl Recorder {
    /// `runtime` and `environment` are the variables as the first script gets them.
    pub fn new(start: RunStart, runtime: &Vars, environment: &Vars) -> Self {
        Self {
            start,
            seen: [runtime.clone(), environment.clone()],
            assigned: [BTreeMap::new(), BTreeMap::new()],
        }
    }

    /// Notes what was set since the last call.
    pub fn note(&mut self, runtime: &Vars, environment: &Vars) {
        let at = self.start.clock.tick();
        let known = self.seen.iter_mut().zip(&mut self.assigned);
        for ((seen, assigned), now) in known.zip([runtime, environment]) {
            for (key, value) in now {
                if seen.get(key) != Some(value) {
                    let (key, value) = (key.clone(), value.clone());
                    seen.insert(key.clone(), value.clone());
                    assigned.insert(key.clone(), Assigned { key, value, at });
                }
            }
        }
    }

    pub fn finish(self) -> RunChanges {
        let [runtime, environment] = self.assigned.map(|all| all.into_values().collect());
        RunChanges {
            start: self.start,
            runtime,
            environment,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Write {
    at: u64,
    /// When the session took it over, if a run made it: some time after the script set it.
    from_run: Option<u64>,
}

/// Who changed a variable last, by its name.
#[derive(Debug, Default)]
struct Writes(BTreeMap<String, Write>);

enum Verdict {
    Take,
    /// Another run set it later.
    Later,
    /// A person changed it since the run started.
    Person,
}

impl Writes {
    fn verdict(&self, new: &Assigned, start: u64) -> Verdict {
        match self.0.get(&new.key) {
            Some(last) if last.at > start && last.from_run.is_none() => Verdict::Person,
            Some(last) if last.at > new.at => Verdict::Later,
            _ => Verdict::Take,
        }
    }

    /// Whether the session took over `key` from a run after `start`.
    fn taken_since(&self, key: &str, start: u64) -> bool {
        let taken = self.0.get(key).and_then(|last| last.from_run);
        taken.is_some_and(|taken| taken > start)
    }

    fn note(&mut self, key: &str, at: u64, from_run: Option<u64>) {
        self.0.insert(key.to_string(), Write { at, from_run });
    }
}

/// When the variables of a session were changed, and by whom.
#[derive(Debug, Default)]
pub(crate) struct Ledger {
    clock: Clock,
    runtime: Writes,
    environments: BTreeMap<String, Writes>,
    /// When all runtime variables were cleared last.
    cleared: u64,
    /// When environments went away. One that has the name later is another one.
    gone: BTreeMap<String, u64>,
}

/// What the session takes over from a run.
#[derive(Debug, Default)]
pub(crate) struct Taken {
    pub runtime: Vars,
    /// The environment the run was started in, and its new values.
    pub environment: Option<(String, Vars)>,
    /// What a person should know about the rest.
    pub notes: Vec<String>,
}

impl Ledger {
    /// The start of a run in `environment`, which has `values`.
    pub fn start(&self, environment: Option<&str>, values: Vars) -> RunStart {
        RunStart {
            clock: self.clock.clone(),
            at: self.clock.tick(),
            environment: environment.map(String::from),
            values,
        }
    }

    /// Whether the run was started in the collection that is open.
    pub fn is_ours(&self, changes: &RunChanges) -> bool {
        Arc::ptr_eq(&self.clock.0, &changes.start.clock.0)
    }

    /// A person set the runtime variable `key`.
    pub fn runtime_set(&mut self, key: &str) {
        self.runtime.note(key, self.clock.tick(), None);
    }

    pub fn runtime_cleared(&mut self) {
        self.cleared = self.clock.tick();
        self.runtime = Writes::default();
    }

    /// A person set or removed `key` of `environment`.
    pub fn environment_changed(&mut self, environment: &str, key: &str) {
        let at = self.clock.tick();
        let writes = self
            .environments
            .entry(environment.to_string())
            .or_default();
        writes.note(key, at, None);
    }

    pub fn environment_gone(&mut self, name: &str) {
        self.environments.remove(name);
        self.gone.insert(name.to_string(), self.clock.tick());
    }

    /// What of `changes` the session takes over. `values` gives those an environment has now;
    /// none when there is no such environment.
    pub fn take(
        &mut self,
        changes: &RunChanges,
        values: impl FnOnce(&str) -> Option<Vars>,
    ) -> Taken {
        let mut taken = Taken::default();
        if !self.is_ours(changes) {
            return taken;
        }
        let start = &changes.start;
        let at = self.clock.tick();
        for new in changes.runtime.iter().filter(|new| new.at > self.cleared) {
            match self.runtime.verdict(new, start.at) {
                Verdict::Take => {
                    self.runtime.note(&new.key, new.at, Some(at));
                    taken.runtime.insert(new.key.clone(), new.value.clone());
                }
                Verdict::Person => taken.notes.push(kept(&new.key)),
                Verdict::Later => {}
            }
        }
        let started_in = start.environment.as_ref();
        let Some(name) = started_in.filter(|_| !changes.environment.is_empty()) else {
            return taken;
        };
        let here = self.gone.get(name).is_none_or(|gone| *gone < start.at);
        let Some(now) = values(name).filter(|_| here) else {
            taken.notes.push(format!(
                "environment '{name}' is gone; what this request set in it is not kept"
            ));
            return taken;
        };
        let writes = self.environments.entry(name.clone()).or_default();
        let mut set = Vars::new();
        for new in &changes.environment {
            // Changed in a file or by another program, which no command of this session tells.
            let elsewhere = now.get(&new.key) != start.values.get(&new.key)
                && !writes.taken_since(&new.key, start.at);
            match writes.verdict(new, start.at) {
                Verdict::Take if !elsewhere => {
                    writes.note(&new.key, new.at, Some(at));
                    set.insert(new.key.clone(), new.value.clone());
                }
                Verdict::Later => {}
                Verdict::Take | Verdict::Person => taken.notes.push(kept(&new.key)),
            }
        }
        taken.environment = Some((name.clone(), set));
        taken
    }
}

fn kept(key: &str) -> String {
    format!(
        "'{key}' was changed while this request was open; the newer value is kept, not the one \
         this request set"
    )
}
