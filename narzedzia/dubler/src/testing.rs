//! Atrapa [`Runner`] do testów: reguły dopasowują polecenia po fragmentach
//! tekstu, a każde wywołanie jest zapisywane. Nieznane polecenie kończy się
//! błędem, więc test nie przeoczy niespodziewanego wywołania systemowego.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use anyhow::{Result, anyhow};

use crate::runner::{Background, CmdOutput, CmdSpec, Runner};

type Handler = Box<dyn Fn(&CmdSpec) -> Result<CmdOutput>>;

struct Rule {
    needles: Vec<String>,
    handler: Handler,
    remaining: Cell<Option<usize>>,
}

impl Rule {
    fn matches(&self, text: &str) -> bool {
        self.remaining.get() != Some(0) && self.needles.iter().all(|n| text.contains(n.as_str()))
    }
}

/// Zachowanie procesu uruchomionego w tle przez atrapę.
#[derive(Debug, Clone, Default)]
pub struct FakeSpawn {
    /// Czy proces żyje od razu po starcie (false = natychmiast padł).
    pub alive: bool,
    /// Czy ignoruje grzeczne zamknięcie (`wait_for` nigdy się nie kończy).
    pub hang: bool,
    pub output: CmdOutput,
}

impl FakeSpawn {
    pub fn alive() -> Self {
        Self {
            alive: true,
            ..Self::default()
        }
    }

    pub fn dead(output: CmdOutput) -> Self {
        Self {
            alive: false,
            hang: false,
            output,
        }
    }
}

struct SpawnRule {
    needles: Vec<String>,
    spawn: FakeSpawn,
}

#[derive(Default)]
pub struct FakeRunner {
    rules: RefCell<Vec<Rule>>,
    spawns: RefCell<Vec<SpawnRule>>,
    calls: RefCell<Vec<CmdSpec>>,
}

fn needles(n: &[&str]) -> Vec<String> {
    n.iter().map(|s| s.to_string()).collect()
}

impl FakeRunner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stała odpowiedź na pasujące polecenia. Później dodane reguły wygrywają.
    pub fn on(&self, n: &[&str], out: CmdOutput) -> &Self {
        self.on_fn(n, move |_| Ok(out.clone()))
    }

    /// Odpowiedź jednorazowa (potem reguła wygasa).
    pub fn once(&self, n: &[&str], out: CmdOutput) -> &Self {
        self.push(n, Box::new(move |_| Ok(out.clone())), Some(1));
        self
    }

    pub fn on_fn(&self, n: &[&str], f: impl Fn(&CmdSpec) -> Result<CmdOutput> + 'static) -> &Self {
        self.push(n, Box::new(f), None);
        self
    }

    fn push(&self, n: &[&str], handler: Handler, times: Option<usize>) {
        self.rules.borrow_mut().push(Rule {
            needles: needles(n),
            handler,
            remaining: Cell::new(times),
        });
    }

    pub fn on_spawn(&self, n: &[&str], spawn: FakeSpawn) -> &Self {
        self.spawns.borrow_mut().push(SpawnRule {
            needles: needles(n),
            spawn,
        });
        self
    }

    pub fn specs(&self) -> Vec<CmdSpec> {
        self.calls.borrow().clone()
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.borrow().iter().map(CmdSpec::display).collect()
    }

    pub fn count(&self, n: &[&str]) -> usize {
        self.calls()
            .iter()
            .filter(|c| n.iter().all(|x| c.contains(x)))
            .count()
    }

    pub fn called(&self, n: &[&str]) -> bool {
        self.count(n) > 0
    }
}

impl Runner for FakeRunner {
    fn run(&self, spec: &CmdSpec) -> Result<CmdOutput> {
        self.calls.borrow_mut().push(spec.clone());
        let text = spec.display();
        let rules = self.rules.borrow();
        let rule = rules
            .iter()
            .rev()
            .find(|r| r.matches(&text))
            .ok_or_else(|| anyhow!("FakeRunner: brak reguły dla `{text}`"))?;
        if let Some(n) = rule.remaining.get() {
            rule.remaining.set(Some(n - 1));
        }
        (rule.handler)(spec)
    }

    fn spawn(&self, spec: &CmdSpec) -> Result<Box<dyn Background>> {
        self.calls.borrow_mut().push(spec.clone());
        let text = spec.display();
        let spawns = self.spawns.borrow();
        let rule = spawns
            .iter()
            .rev()
            .find(|r| r.needles.iter().all(|n| text.contains(n.as_str())))
            .ok_or_else(|| anyhow!("FakeRunner: brak reguły spawn dla `{text}`"))?;
        Ok(Box::new(FakeBackground {
            spawn: rule.spawn.clone(),
            finished: !rule.spawn.alive,
        }))
    }
}

struct FakeBackground {
    spawn: FakeSpawn,
    finished: bool,
}

impl Background for FakeBackground {
    fn is_running(&mut self) -> bool {
        !self.finished
    }

    fn wait_for(&mut self, _timeout: Duration) -> Result<Option<CmdOutput>> {
        if self.finished || !self.spawn.hang {
            self.finished = true;
            Ok(Some(self.spawn.output.clone()))
        } else {
            Ok(None)
        }
    }

    fn terminate(&mut self, _grace: Duration) -> Result<CmdOutput> {
        let mut out = self.spawn.output.clone();
        if !self.finished {
            out.code = None;
            out.signal = Some(15);
        }
        self.finished = true;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_and_records() {
        let f = FakeRunner::new();
        f.on(&["pacman", "-Q"], CmdOutput::ok("a 1\n"));
        f.once(&["pacman", "-Q"], CmdOutput::ok("once\n"));
        let s = CmdSpec::new("pacman").arg("-Q");
        assert_eq!(f.run(&s).unwrap().stdout, "once\n");
        assert_eq!(f.run(&s).unwrap().stdout, "a 1\n");
        assert!(f.run(&CmdSpec::new("rm").arg("-rf")).is_err());
        assert_eq!(f.count(&["pacman"]), 2);
        assert!(f.called(&["rm"]));
    }

    #[test]
    fn fake_background() {
        let f = FakeRunner::new();
        f.on_spawn(
            &["boot"],
            FakeSpawn {
                alive: true,
                hang: true,
                output: CmdOutput::ok("log"),
            },
        );
        let mut bg = f.spawn(&CmdSpec::new("boot")).unwrap();
        assert!(bg.is_running());
        assert!(bg.wait_for(Duration::ZERO).unwrap().is_none());
        assert_eq!(bg.terminate(Duration::ZERO).unwrap().signal, Some(15));
        assert!(!bg.is_running());
    }
}
