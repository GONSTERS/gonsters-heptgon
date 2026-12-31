//! Points that are computed from other points (FR-D07): expressions over the last values,
//! aggregates over time windows and filters over the last readings (FR-D12).
//!
//! The rules (FR-C05): a bad input never gives a value; an uncertain input gives an uncertain
//! result; a result that is not finite is bad. A window without a good value is bad, and a window
//! with some values that were not good is uncertain over the good ones.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use heptgon_config::model::{
    AggregateFunction, Derived, Edge, FilterFunction, InputRef, OeeValue, PointConfig,
};
use heptgon_config::script::Fault;
use heptgon_connector_sdk::Reading;
use heptgon_core::hierarchy::PointPath;
use heptgon_core::names::Segment;
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};

use crate::pipeline::LastReading;

/// An input: the connection that reads it and its path there.
pub(crate) type Source = (Segment, PointPath);

/// The good values of one window. Constant size, whatever the rate.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Window {
    good: u64,
    not_good: u64,
    sum: f64,
    // shortcut: integers beyond 2^53 lose precision in min and max, keep `Value` if one matters.
    min: f64,
    max: f64,
    reason: Option<QualityReason>,
    first: f64,
    last: f64,
    /// Welford's running mean and sum of squared differences, for the standard deviation.
    mean: f64,
    m2: f64,
    squares: f64,
}

/// A value and, if it is uncertain, why.
type Marked = (f64, Option<QualityReason>);

/// What a filter remembers. Bounded by the `samples` of the function; a bad reading clears it.
#[derive(Debug, Clone, PartialEq, Default)]
struct Filtered {
    /// The last readings, for `mean` and `median`.
    values: VecDeque<Marked>,
    /// The reading before, for `lowpass` and `rate`.
    previous: Option<(Marked, Instant)>,
    /// The result of `lowpass` and `rate`.
    out: Option<Marked>,
    /// Set from a bad reading until the next one that is not.
    bad: Option<QualityReason>,
}

impl Filtered {
    fn add(&mut self, function: FilterFunction, x: Marked, now: Instant) {
        self.bad = None;
        match function {
            FilterFunction::Mean { samples } | FilterFunction::Median { samples } => {
                if self.values.len() >= usize::from(samples) {
                    self.values.pop_front();
                }
                self.values.push_back(x);
            }
            FilterFunction::LowPass { tau } => {
                let y = match (self.out, self.previous) {
                    (Some((y, _)), Some((_, then))) => {
                        let dt = now.saturating_duration_since(then).as_secs_f64();
                        y + (1.0 - (-dt / tau.as_secs_f64()).exp()) * (x.0 - y)
                    }
                    _ => x.0,
                };
                // Readings at the far ends of the range overflow: start again from this one.
                let y = if y.is_finite() { y } else { x.0 };
                self.out = Some((y, x.1));
                self.previous = Some((x, now));
            }
            FilterFunction::Rate => {
                if let Some(((before, why), then)) = self.previous {
                    let dt = now.saturating_duration_since(then).as_secs_f64();
                    // Two readings of the same instant say nothing about speed.
                    if dt <= 0.0 {
                        return;
                    }
                    self.out = Some(((x.0 - before) / dt, x.1.or(why)));
                }
                self.previous = Some((x, now));
            }
        }
    }

    /// The result now, `None` while there is not enough to say.
    fn result(&self, function: FilterFunction) -> Option<Marked> {
        let why = || self.values.iter().find_map(|v| v.1);
        match function {
            FilterFunction::Mean { .. } => {
                #[allow(clippy::cast_precision_loss)]
                let count = self.values.len() as f64;
                let sum: f64 = self.values.iter().map(|v| v.0).sum();
                (!self.values.is_empty()).then(|| (sum / count, why()))
            }
            FilterFunction::Median { .. } => {
                let mut sorted: Vec<f64> = self.values.iter().map(|v| v.0).collect();
                sorted.sort_by(f64::total_cmp);
                let middle = sorted.len() / 2;
                let high = *sorted.get(middle)?;
                let low = if sorted.len().is_multiple_of(2) {
                    *sorted.get(middle.checked_sub(1)?)?
                } else {
                    high
                };
                Some((f64::midpoint(low, high), why()))
            }
            FilterFunction::LowPass { .. } | FilterFunction::Rate => self.out,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Rule {
    Expression {
        expr: heptgon_config::expression::Expr,
        inputs: Vec<Source>,
    },
    Script {
        script: heptgon_config::script::Script,
        inputs: Vec<Source>,
        /// The `state` variables, from the start of this point.
        state: Vec<f64>,
        /// When the script last gave a value; `None` after anything else.
        ran: Option<Instant>,
    },
    Oee {
        inputs: Vec<Source>,
        good: bool,
        reset: bool,
        ideal_cycle_s: f64,
        value: OeeValue,
        sums: Production,
    },
    Aggregate {
        of: Source,
        function: AggregateFunction,
        window: Window,
    },
    Filter {
        of: Source,
        function: FilterFunction,
        state: Filtered,
    },
    /// Computed by a program; the daemon feeds its answers in as readings (FR-D14).
    Processor { inputs: Vec<Source> },
    Sample {
        of: Source,
        on: Source,
        edge: Edge,
        /// The trigger as read last, `None` before the first good reading.
        trigger: Option<f64>,
        fired: Fired,
    },
}

/// What an OEE point has counted since it started or was reset.
#[derive(Debug, Clone, PartialEq, Default)]
struct Production {
    run_s: f64,
    down_s: f64,
    total: f64,
    good: f64,
    stops: u32,
    /// The signals at the last tick; `None` at the start and after a bad one.
    before: Option<(Instant, bool, f64, f64)>,
    /// The value of `reset`.
    shift: Option<f64>,
}

impl Production {
    /// The signals now. The time since the last tick counts as what the machine did then.
    fn add(&mut self, now: Instant, running: bool, total: f64, good: f64) {
        if let Some((then, was_running, total_then, good_then)) = self.before {
            let dt = now.saturating_duration_since(then).as_secs_f64();
            if was_running {
                self.run_s += dt;
                self.stops = self.stops.saturating_add(u32::from(!running));
            } else {
                self.down_s += dt;
            }
            // A counter that went back started again.
            let grown = |from: f64, to: f64| if to < from { to } else { to - from };
            self.total += grown(total_then, total);
            self.good += grown(good_then, good);
        }
        self.before = Some((now, running, total, good));
    }

    /// Not a number while there is nothing to divide by.
    fn value(&self, value: OeeValue, ideal_cycle_s: f64) -> f64 {
        let time = self.run_s + self.down_s;
        match value {
            OeeValue::Oee => ideal_cycle_s * self.good / time,
            OeeValue::Availability => self.run_s / time,
            OeeValue::Performance => ideal_cycle_s * self.total / self.run_s,
            OeeValue::Quality => self.good / self.total,
            OeeValue::RunSeconds => self.run_s,
            OeeValue::DownSeconds => self.down_s,
            OeeValue::Stops => f64::from(self.stops),
        }
    }
}

/// An edge waits one tick before its sample, so that the rest of the poll is in.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Fired {
    No,
    Now,
    Waited,
}

/// The values of all inputs and the worst of their qualities.
type Latest = (Vec<f64>, Quality, Option<QualityReason>);

/// The values of all inputs, or why one of them has none. `None` before each was read once.
fn latest<'a>(
    inputs: &[Source],
    last: impl Fn(&Source) -> Option<&'a LastReading>,
) -> Option<Result<Latest, QualityReason>> {
    let mut values = Vec::with_capacity(inputs.len());
    let mut worst = (Quality::Good, None);
    for input in inputs {
        let l = last(input)?;
        match l.value.as_ref().and_then(number) {
            Some(x) if l.quality != Quality::Bad => values.push(x),
            _ => return Some(Err(l.reason.unwrap_or(QualityReason::Unknown))),
        }
        if l.quality != Quality::Good {
            worst = (l.quality, l.reason);
        }
    }
    Some(Ok((values, worst.0, worst.1)))
}

/// The state of one derived point.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DerivedPoint {
    rule: Rule,
    data_type: DataType,
    every: Duration,
    due: Option<Instant>,
}

impl DerivedPoint {
    /// `None` for a point that is read.
    pub(crate) fn new(connection: &Segment, point: &PointConfig) -> Option<Self> {
        let id = |input: &InputRef| {
            let of = input.connection.as_ref().unwrap_or(connection);
            (of.clone(), input.path.clone())
        };
        let (rule, every) = match point.derived.as_ref()? {
            Derived::Expression { expr, inputs } => (
                Rule::Expression {
                    expr: expr.clone(),
                    inputs: inputs.iter().map(id).collect(),
                },
                point.interval,
            ),
            Derived::Script { script, inputs } => (
                Rule::Script {
                    state: script.initial_state(),
                    script: script.clone(),
                    inputs: inputs.iter().map(id).collect(),
                    ran: None,
                },
                point.interval,
            ),
            Derived::Oee {
                inputs,
                good,
                reset,
                ideal_cycle_s,
                value,
            } => (
                Rule::Oee {
                    inputs: inputs.iter().map(id).collect(),
                    good: *good,
                    reset: *reset,
                    ideal_cycle_s: *ideal_cycle_s,
                    value: *value,
                    sums: Production::default(),
                },
                point.interval,
            ),
            Derived::Aggregate {
                of,
                function,
                window,
            } => (
                Rule::Aggregate {
                    of: id(of),
                    function: *function,
                    window: Window::default(),
                },
                *window,
            ),
            Derived::Filter { of, function } => (
                Rule::Filter {
                    of: id(of),
                    function: *function,
                    state: Filtered::default(),
                },
                point.interval,
            ),
            Derived::Processor { inputs, .. } => (
                Rule::Processor {
                    inputs: inputs.iter().map(id).collect(),
                },
                point.interval,
            ),
            Derived::Sample { of, on, edge } => (
                Rule::Sample {
                    of: id(of),
                    on: id(on),
                    edge: *edge,
                    trigger: None,
                    fired: Fired::No,
                },
                point.interval,
            ),
        };
        Some(Self {
            rule,
            data_type: point.data_type.clone(),
            every,
            due: None,
        })
    }

    /// Every input of the point, which has to be computed before it.
    pub(crate) fn sources(&self) -> Vec<&Source> {
        match &self.rule {
            Rule::Expression { inputs, .. }
            | Rule::Script { inputs, .. }
            | Rule::Oee { inputs, .. }
            | Rule::Processor { inputs } => inputs.iter().collect(),
            Rule::Aggregate { of, .. } | Rule::Filter { of, .. } => vec![of],
            Rule::Sample { of, on, .. } => vec![of, on],
        }
    }

    /// The input whose readings this point collects.
    pub(crate) fn collects(&self) -> Option<&Source> {
        match &self.rule {
            Rule::Aggregate { of, .. } | Rule::Filter { of, .. } => Some(of),
            Rule::Sample { on, .. } => Some(on),
            Rule::Expression { .. }
            | Rule::Script { .. }
            | Rule::Oee { .. }
            | Rule::Processor { .. } => None,
        }
    }

    /// Adds one reading of the collected input.
    pub(crate) fn collect(
        &mut self,
        value: Option<&Value>,
        quality: Quality,
        reason: Option<QualityReason>,
        now: Instant,
    ) {
        let w = match &mut self.rule {
            Rule::Aggregate { window, .. } => window,
            Rule::Filter {
                function, state, ..
            } => {
                let why = reason.unwrap_or(QualityReason::Unknown);
                match value.and_then(number).filter(|x| x.is_finite()) {
                    Some(x) if quality != Quality::Bad => {
                        let why = (quality != Quality::Good).then_some(why);
                        state.add(*function, (x, why), now);
                    }
                    _ => {
                        *state = Filtered {
                            bad: Some(why),
                            ..Filtered::default()
                        };
                    }
                }
                return;
            }
            Rule::Sample {
                edge,
                trigger,
                fired,
                ..
            } => {
                // A reading that is not good forgets the trigger: what comes back is no edge.
                let now = value.and_then(number).filter(|_| quality == Quality::Good);
                let edged = match (*trigger, now) {
                    (Some(a), Some(b)) => match edge {
                        Edge::Rising => b > a,
                        Edge::Falling => b < a,
                        Edge::Change => (b - a).abs() > 0.0,
                    },
                    _ => false,
                };
                *trigger = now;
                if edged {
                    *fired = Fired::Now;
                }
                return;
            }
            Rule::Expression { .. }
            | Rule::Script { .. }
            | Rule::Oee { .. }
            | Rule::Processor { .. } => return,
        };
        match value.and_then(number).filter(|_| quality == Quality::Good) {
            Some(x) => {
                w.min = if w.good == 0 { x } else { w.min.min(x) };
                w.max = if w.good == 0 { x } else { w.max.max(x) };
                w.sum += x;
                w.good += 1;
                if w.good == 1 {
                    w.first = x;
                }
                w.last = x;
                #[allow(clippy::cast_precision_loss)]
                let step = (x - w.mean) / w.good as f64;
                let before = x - w.mean;
                w.mean += step;
                w.m2 += before * (x - w.mean);
                w.squares += x * x;
            }
            None => {
                w.not_good += 1;
                w.reason = reason.or(w.reason);
            }
        }
    }

    /// The reading that is due at `now`, if one is. The first call only starts the clock.
    pub(crate) fn due<'a>(
        &mut self,
        now: Instant,
        last: impl Fn(&Source) -> Option<&'a LastReading>,
    ) -> Option<Reading> {
        if let Rule::Sample { of, fired, .. } = &mut self.rule {
            return match fired {
                Fired::No => None,
                Fired::Now => {
                    *fired = Fired::Waited;
                    None
                }
                Fired::Waited => {
                    *fired = Fired::No;
                    last(of).map(|l| Reading {
                        value: l.value.clone().filter(|_| l.quality != Quality::Bad),
                        quality: l.quality,
                        reason: l.reason,
                        source_ts: l.source_ts,
                    })
                }
            };
        }
        let due = *self.due.get_or_insert(now + self.every);
        if now < due {
            return None;
        }
        // Skips periods that were missed instead of catching up in a burst.
        self.due = Some((due + self.every).max(now));
        let (value, quality, reason) = match &mut self.rule {
            Rule::Expression { expr, inputs } => match latest(inputs, last)? {
                Ok((values, quality, reason)) => (expr.eval(&values), quality, reason),
                Err(why) => return Some(Reading::bad(why)),
            },
            Rule::Script {
                script,
                inputs,
                state,
                ran,
            } => {
                // Time without good inputs is not integrated: `dt` starts again.
                let before = ran.take();
                let (values, quality, reason) = match latest(inputs, last)? {
                    Ok(latest) => latest,
                    Err(why) => return Some(Reading::bad(why)),
                };
                let dt = before.map_or(0.0, |then| {
                    now.saturating_duration_since(then).as_secs_f64()
                });
                match script.run(&values, dt, state) {
                    Ok(x) => {
                        *ran = Some(now);
                        (x, quality, reason)
                    }
                    Err(Fault::NotFinite) => return Some(Reading::bad(QualityReason::NonFinite)),
                    Err(Fault::TooManySteps) => {
                        return Some(Reading::bad(QualityReason::ConfigError));
                    }
                }
            }
            Rule::Oee {
                inputs,
                good,
                reset,
                ideal_cycle_s,
                value,
                sums,
            } => {
                let (values, quality, reason) = match latest(inputs, last)? {
                    Ok(latest) => latest,
                    Err(why) => {
                        sums.before = None;
                        return Some(Reading::bad(why));
                    }
                };
                let mut values = values.into_iter();
                let running = values.next()? != 0.0;
                let total = values.next()?;
                let good = if *good { values.next()? } else { total };
                if *reset {
                    let shift = values.next()?;
                    if sums.shift.is_some_and(|was| was.total_cmp(&shift).is_ne()) {
                        *sums = Production::default();
                    }
                    sums.shift = Some(shift);
                }
                sums.add(now, running, total, good);
                (sums.value(*value, *ideal_cycle_s), quality, reason)
            }
            // Answered above, or by the program.
            Rule::Sample { .. } | Rule::Processor { .. } => return None,
            Rule::Filter {
                of,
                function,
                state,
            } => {
                last(of)?;
                if let Some(why) = state.bad {
                    return Some(Reading::bad(why));
                }
                match state.result(*function)? {
                    (x, None) => (x, Quality::Good, None),
                    (x, why) => (x, Quality::Uncertain, why),
                }
            }
            Rule::Aggregate {
                of,
                function,
                window,
            } => {
                last(of)?;
                let w = std::mem::take(window);
                if w.good == 0 {
                    return Some(Reading::bad(w.reason.unwrap_or(QualityReason::Unknown)));
                }
                #[allow(clippy::cast_precision_loss)]
                let count = w.good as f64;
                let x = match function {
                    AggregateFunction::Min => w.min,
                    AggregateFunction::Max => w.max,
                    AggregateFunction::Mean => w.sum / count,
                    AggregateFunction::Count => count,
                    AggregateFunction::StdDev => (w.m2 / count).max(0.0).sqrt(),
                    AggregateFunction::Rms => (w.squares / count).sqrt(),
                    AggregateFunction::Range => w.max - w.min,
                    AggregateFunction::Delta => w.last - w.first,
                };
                if w.not_good == 0 {
                    (x, Quality::Good, None)
                } else {
                    (x, Quality::Uncertain, w.reason)
                }
            }
        };
        if !value.is_finite() {
            return Some(Reading::bad(QualityReason::NonFinite));
        }
        Some(Reading {
            value: Some(typed(value, &self.data_type)),
            quality,
            reason,
            source_ts: None,
        })
    }
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        other => other.to_f64(),
    }
}

/// A computed number as the value to convert to the declared type. Rounding to `float32` is
/// expected; a fraction for an integer type or another number than 0 or 1 for a bool is not, and
/// the conversion marks it bad.
fn typed(x: f64, to: &DataType) -> Value {
    match to {
        DataType::Bool if x == 0.0 || x == 1.0 => Value::Bool(x == 1.0),
        #[allow(clippy::cast_possible_truncation)]
        DataType::Float32 if (x as f32).is_finite() => Value::F32(x as f32),
        _ => Value::F64(x),
    }
}

#[cfg(test)]
mod tests {
    use heptgon_config::Config;
    use heptgon_core::time::UtcTime;

    use super::*;
    use crate::pipeline::{Mapper, build_plan};

    const YAML: &str = "
node: { id: e, enterprise: x, site: y, hierarchy: [asset] }
sinks: [{ id: j, type: mqtt-json, url: 'mqtt://127.0.0.1:1883', queue: { overflow: drop_oldest } }]
connections:
  - id: c
    connector: sim
    asset: a
    points:
      - { path: ratio, type: float32, expression: '[temp/c] / load' }
      - { path: hot, type: bool, expression: '[temp/c] > 50' }
      - { path: temp/c, address: 'counter', type: int16 }
      - { path: load, address: 'counter', type: int16 }
      - { path: mean, type: float64, aggregate: { of: temp/c, function: mean, window_s: 60 } }
      - { path: n, type: uint32, aggregate: { of: temp/c, function: count, window_s: 60 } }
";

    #[test]
    fn a_low_pass_recovers_after_values_too_far_apart() {
        let tau = Duration::from_secs(1);
        let low = FilterFunction::LowPass { tau };
        let mut f = Filtered::default();
        let now = Instant::now();
        for (n, x) in [f64::MAX, -f64::MAX, 1.0].into_iter().enumerate() {
            f.add(low, (x, None), now + tau * u32::try_from(n).unwrap());
        }
        assert!(f.result(low).is_some_and(|(y, _)| y.is_finite()));
    }

    fn ts() -> UtcTime {
        UtcTime::from_unix_nanos(1_700_000_000_000_000_000).unwrap()
    }

    fn mapper() -> Mapper {
        Mapper::new(&build_plan(&Config::parse(YAML).unwrap()).unwrap()).unwrap()
    }

    fn put(m: &mut Mapper, slot: usize, x: i64, quality: Quality, now: Instant) {
        let reading = match quality {
            Quality::Bad => Reading::bad(QualityReason::Timeout),
            quality => Reading {
                quality,
                ..Reading::good(Value::I64(x), None)
            },
        };
        m.map(slot, reading, ts(), now).unwrap();
    }

    /// Value and quality by point path of the samples that are due.
    fn tick(m: &mut Mapper, now: Instant) -> Vec<(String, Option<Value>, Quality)> {
        let mut due: Vec<_> = m
            .tick(now, ts())
            .unwrap()
            .iter()
            .map(|s| {
                let point = s.point().to_string();
                let name = point.rsplit('/').next().unwrap().to_owned();
                (name, s.value().cloned(), s.quality())
            })
            .collect();
        due.sort_by(|a, b| a.0.cmp(&b.0));
        due
    }

    fn of<'a>(
        due: &'a [(String, Option<Value>, Quality)],
        name: &str,
    ) -> (&'a Option<Value>, Quality) {
        let (_, v, q) = due.iter().find(|d| d.0 == name).unwrap();
        (v, *q)
    }

    const SCRIPT: &str = "
node: { id: e, enterprise: x, site: y, hierarchy: [asset], allow_scripts: true }
sinks: [{ id: j, type: mqtt-json, url: 'mqtt://127.0.0.1:1883', queue: { overflow: drop_oldest } }]
connections:
  - id: c
    connector: sim
    asset: a
    points:
      - { path: load, address: 'counter', type: int16 }
      - path: total
        type: float64
        script:
          inputs: { x: load }
          code: 'state total = 0; total = total + x * dt; total / (x - 9) * (x - 9)'
";

    #[test]
    fn a_script_keeps_its_state_and_counts_the_time_it_ran() {
        let mut m = Mapper::new(&build_plan(&Config::parse(SCRIPT).unwrap()).unwrap()).unwrap();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        assert!(tick(&mut m, at(0)).is_empty(), "nothing was read yet");
        put(&mut m, 0, 2, Quality::Good, at(0));
        let value = |m: &mut Mapper, now| {
            let due = tick(m, now);
            let (v, q) = of(&due, "total");
            (v.clone(), q)
        };
        let good = |x| (Some(Value::F64(x)), Quality::Good);
        assert_eq!(
            value(&mut m, at(2)),
            good(0.0),
            "no time before the first run"
        );
        assert_eq!(value(&mut m, at(5)), good(6.0));

        // Nothing is added for the time the input was bad.
        put(&mut m, 0, 2, Quality::Bad, at(5));
        assert_eq!(value(&mut m, at(20)), (None, Quality::Bad));
        put(&mut m, 0, 4, Quality::Uncertain, at(20));
        assert_eq!(
            value(&mut m, at(22)),
            (Some(Value::F64(6.0)), Quality::Uncertain)
        );
        assert_eq!(value(&mut m, at(23)).0, Some(Value::F64(10.0)));

        // A run without a value leaves the state: 9 divides by zero.
        put(&mut m, 0, 9, Quality::Good, at(23));
        assert_eq!(value(&mut m, at(25)), (None, Quality::Bad));
        put(&mut m, 0, 1, Quality::Good, at(25));
        assert_eq!(value(&mut m, at(27)), good(10.0));
    }

    #[test]
    fn oee_and_downtime_of_a_shift() {
        let point = |value: &str| {
            format!(
                "      - {{ path: {value}, type: float64, oee: {{ running: run, total: total, good: good, reset: shift, ideal_cycle_s: 2, value: {value} }} }}\n"
            )
        };
        let values = [
            "oee",
            "availability",
            "performance",
            "quality",
            "run_s",
            "down_s",
            "stops",
        ];
        let yaml = format!(
            "node: {{ id: e, enterprise: x, site: y, hierarchy: [asset] }}
sinks: [{{ id: j, type: mqtt-json, url: 'mqtt://127.0.0.1:1883', queue: {{ overflow: drop_oldest }} }}]
connections:
  - id: c
    connector: sim
    asset: a
    points:
      - {{ path: run, address: counter, type: bool }}
      - {{ path: total, address: counter, type: int32 }}
      - {{ path: good, address: counter, type: int32 }}
      - {{ path: shift, address: counter, type: int16 }}
{}",
            values.map(point).concat()
        );
        let mut m = Mapper::new(&build_plan(&Config::parse(&yaml).unwrap()).unwrap()).unwrap();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let feed = |m: &mut Mapper, readings: [i64; 4], quality, now| {
            for (slot, x) in readings.into_iter().enumerate() {
                let x = if slot == 0 { i64::from(x != 0) } else { x };
                let reading = match quality {
                    Quality::Bad => Reading::bad(QualityReason::Timeout),
                    _ if slot == 0 => Reading::good(Value::Bool(x != 0), None),
                    _ => Reading::good(Value::I64(x), None),
                };
                m.map(slot, reading, ts(), now).unwrap();
            }
        };
        let read = |m: &mut Mapper, now| {
            let due = tick(m, now);
            values.map(|name| match of(&due, name) {
                (Some(Value::F64(x)), _) => Some((x * 1000.0).round() / 1000.0),
                _ => None,
            })
        };

        // The counters are at 100 when the gateway starts: only what is made from now on counts.
        feed(&mut m, [1, 100, 100, 1], Quality::Good, at(0));
        tick(&mut m, at(0));
        assert_eq!(
            read(&mut m, at(2)),
            [None, None, None, None, Some(0.0), Some(0.0), Some(0.0)]
        );
        // Twelve seconds of running, five parts of which four are good.
        feed(&mut m, [1, 105, 104, 1], Quality::Good, at(14));
        assert_eq!(
            read(&mut m, at(14)),
            [
                Some(0.667),
                Some(1.0),
                Some(0.833),
                Some(0.8),
                Some(12.0),
                Some(0.0),
                Some(0.0)
            ]
        );
        // Then four seconds stopped.
        feed(&mut m, [0, 105, 104, 1], Quality::Good, at(16));
        read(&mut m, at(16));
        feed(&mut m, [0, 105, 104, 1], Quality::Good, at(20));
        assert_eq!(
            read(&mut m, at(20)),
            [
                Some(0.444),
                Some(0.778),
                Some(0.714),
                Some(0.8),
                Some(14.0),
                Some(4.0),
                Some(1.0)
            ]
        );
        // What happens while a signal is bad is not counted, neither time nor parts.
        feed(&mut m, [0, 0, 0, 1], Quality::Bad, at(22));
        assert_eq!(read(&mut m, at(22)), [None; 7]);
        feed(&mut m, [0, 200, 199, 1], Quality::Good, at(100));
        assert_eq!(
            read(&mut m, at(100))[4..],
            [Some(14.0), Some(4.0), Some(1.0)]
        );
        // A counter that starts again adds what it shows.
        feed(&mut m, [0, 3, 3, 1], Quality::Good, at(102));
        assert_eq!(read(&mut m, at(102))[3], Some(0.875));
        // A new shift starts from nothing.
        feed(&mut m, [1, 3, 3, 2], Quality::Good, at(104));
        assert_eq!(
            read(&mut m, at(104))[4..],
            [Some(0.0), Some(0.0), Some(0.0)]
        );
    }

    #[test]
    fn expressions_and_windows_follow_their_inputs() {
        let mut m = mapper();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        assert!(tick(&mut m, at(0)).is_empty(), "nothing was read yet");
        put(&mut m, 0, 40, Quality::Good, at(0));
        put(&mut m, 0, 80, Quality::Good, at(1));
        put(&mut m, 1, 3, Quality::Good, at(1));
        let due = tick(&mut m, at(2));
        #[allow(clippy::cast_possible_truncation)]
        let third = Value::F32((80.0_f64 / 3.0) as f32);
        assert_eq!(of(&due, "ratio"), (&Some(third), Quality::Good));
        assert_eq!(of(&due, "hot"), (&Some(Value::Bool(true)), Quality::Good));
        assert!(!due.iter().any(|d| d.0 == "mean"), "window still open");

        let due = tick(&mut m, at(61));
        assert_eq!(of(&due, "mean"), (&Some(Value::F64(60.0)), Quality::Good));
        assert_eq!(of(&due, "n"), (&Some(Value::U32(2)), Quality::Good));
    }

    #[test]
    fn a_bad_input_never_gives_a_value() {
        let mut m = mapper();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        tick(&mut m, at(0));
        put(&mut m, 0, 40, Quality::Good, at(0));
        put(&mut m, 1, 0, Quality::Good, at(0));
        let due = tick(&mut m, at(2));
        assert_eq!(of(&due, "ratio"), (&None, Quality::Bad), "division by zero");

        put(&mut m, 1, 2, Quality::Uncertain, at(2));
        let due = tick(&mut m, at(4));
        assert_eq!(of(&due, "ratio").1, Quality::Uncertain);

        put(&mut m, 0, 0, Quality::Bad, at(4));
        let due = tick(&mut m, at(6));
        assert_eq!(of(&due, "ratio"), (&None, Quality::Bad));
        assert_eq!(of(&due, "hot"), (&None, Quality::Bad));

        // One good and one bad reading in the window, then a window without any.
        let due = tick(&mut m, at(61));
        assert_eq!(
            of(&due, "mean"),
            (&Some(Value::F64(40.0)), Quality::Uncertain)
        );
        let due = tick(&mut m, at(121));
        assert_eq!(of(&due, "mean"), (&None, Quality::Bad));
    }

    const SPREAD: &str = "
node: { id: e, enterprise: x, site: y, hierarchy: [asset] }
sinks: [{ id: j, type: mqtt-json, url: 'mqtt://127.0.0.1:1883', queue: { overflow: drop_oldest } }]
connections:
  - id: c
    connector: sim
    asset: a
    points:
      - { path: x, address: 'counter', type: int16 }
      - { path: sd, type: float64, aggregate: { of: x, function: stddev, window_s: 60 } }
      - { path: rms, type: float64, aggregate: { of: x, function: rms, window_s: 60 } }
      - { path: range, type: float64, aggregate: { of: x, function: range, window_s: 60 } }
      - { path: delta, type: float64, aggregate: { of: x, function: delta, window_s: 60 } }
";

    #[test]
    fn a_window_gives_its_spread_and_its_change() {
        let config = Config::parse(SPREAD).unwrap();
        let mut m = Mapper::new(&build_plan(&config).unwrap()).unwrap();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        tick(&mut m, at(0));
        for x in [2, 4, 4, 4, 5, 5, 7, 9] {
            put(&mut m, 0, x, Quality::Good, at(1));
        }
        let due = tick(&mut m, at(61));
        let value = |name| match of(&due, name) {
            (Some(Value::F64(x)), Quality::Good) => *x,
            other => panic!("{name}: {other:?}"),
        };
        assert!((value("sd") - 2.0).abs() < 1e-9);
        assert!((value("rms") - 29.0_f64.sqrt()).abs() < 1e-9);
        assert!((value("range") - 7.0).abs() < 1e-9);
        assert!((value("delta") - 7.0).abs() < 1e-9);

        put(&mut m, 0, 5, Quality::Good, at(62));
        let due = tick(&mut m, at(121));
        assert_eq!(of(&due, "sd"), (&Some(Value::F64(0.0)), Quality::Good));
        assert_eq!(of(&due, "delta"), (&Some(Value::F64(0.0)), Quality::Good));
    }

    const FILTERED: &str = "
node: { id: e, enterprise: x, site: y, hierarchy: [asset] }
sinks: [{ id: j, type: mqtt-json, url: 'mqtt://127.0.0.1:1883', queue: { overflow: drop_oldest } }]
connections:
  - id: c
    connector: sim
    asset: a
    points:
      - { path: x, address: 'counter', type: int16 }
      - { path: avg, type: float64, filter: { of: x, function: mean, samples: 3 } }
      - { path: med, type: float64, filter: { of: x, function: median, samples: 3 } }
      - { path: rate, type: float64, filter: { of: x, function: rate } }
      - { path: low, type: float64, filter: { of: x, function: lowpass, tau_s: 10 } }
";

    fn filtered() -> Mapper {
        let config = Config::parse(FILTERED).unwrap();
        Mapper::new(&build_plan(&config).unwrap()).unwrap()
    }

    fn close(due: &[(String, Option<Value>, Quality)], name: &str, expected: f64) {
        match of(due, name) {
            (Some(Value::F64(x)), _) => assert!((x - expected).abs() < 0.01, "{name}: {x}"),
            other => panic!("{name}: {other:?}"),
        }
    }

    #[test]
    fn filters_follow_every_reading_and_publish_once_per_interval() {
        let mut m = filtered();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        assert!(tick(&mut m, at(0)).is_empty(), "nothing was read yet");
        put(&mut m, 0, 0, Quality::Good, at(0));
        let due = tick(&mut m, at(2));
        assert!(
            !due.iter().any(|d| d.0 == "rate"),
            "one reading has no rate"
        );
        close(&due, "avg", 0.0);

        put(&mut m, 0, 100, Quality::Good, at(10));
        let due = tick(&mut m, at(12));
        close(&due, "low", 63.21);
        close(&due, "rate", 10.0);
        close(&due, "avg", 50.0);

        for (x, s) in [(1, 13), (100, 14), (2, 15)] {
            put(&mut m, 0, x, Quality::Good, at(s));
        }
        let due = tick(&mut m, at(20));
        close(&due, "med", 2.0);
        close(&due, "avg", 103.0 / 3.0);
        close(&due, "rate", -98.0);

        // The same instant again: no division by zero, the rate stays.
        put(&mut m, 0, 50, Quality::Good, at(15));
        let due = tick(&mut m, at(30));
        close(&due, "rate", -98.0);
    }

    #[test]
    fn a_filter_starts_over_after_a_bad_reading_and_marks_uncertain_ones() {
        let mut m = filtered();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        tick(&mut m, at(0));
        put(&mut m, 0, 900, Quality::Good, at(0));
        put(&mut m, 0, 0, Quality::Bad, at(1));
        let due = tick(&mut m, at(2));
        for name in ["avg", "med", "rate", "low"] {
            assert_eq!(of(&due, name), (&None, Quality::Bad), "{name}");
        }
        put(&mut m, 0, 4, Quality::Uncertain, at(3));
        let due = tick(&mut m, at(4));
        assert_eq!(
            of(&due, "avg"),
            (&Some(Value::F64(4.0)), Quality::Uncertain)
        );
        assert_eq!(
            of(&due, "low"),
            (&Some(Value::F64(4.0)), Quality::Uncertain)
        );
        for (x, s) in [(8, 5), (8, 6), (8, 7)] {
            put(&mut m, 0, x, Quality::Good, at(s));
        }
        let due = tick(&mut m, at(8));
        assert_eq!(of(&due, "avg"), (&Some(Value::F64(8.0)), Quality::Good));
        assert_eq!(of(&due, "rate"), (&Some(Value::F64(0.0)), Quality::Good));
    }

    const CHAIN: &str = "
node: { id: e, enterprise: x, site: y, hierarchy: [asset] }
sinks: [{ id: j, type: mqtt-json, url: 'mqtt://127.0.0.1:1883', queue: { overflow: drop_oldest } }]
connections:
  - id: c
    connector: sim
    asset: a
    points:
      - { path: f, type: float64, expression: 'e * 9 / 5 + 32' }
      - { path: e, type: float64, expression: '[meter:raw] / 10' }
      - { path: smooth, type: float64, filter: { of: e, function: mean, samples: 5 } }
  - id: meter
    connector: sim
    asset: m
    points:
      - { path: raw, address: 'counter', type: int16 }
";

    #[test]
    fn a_derived_point_of_a_derived_point_is_computed_in_the_same_tick() {
        let plan = build_plan(&Config::parse(CHAIN).unwrap()).unwrap();
        let mut m = Mapper::new(&plan).unwrap();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        tick(&mut m, at(0));
        put(&mut m, 3, 100, Quality::Good, at(0));
        let due = tick(&mut m, at(2));
        assert_eq!(of(&due, "e"), (&Some(Value::F64(10.0)), Quality::Good));
        assert_eq!(of(&due, "f"), (&Some(Value::F64(50.0)), Quality::Good));
        assert_eq!(of(&due, "smooth"), (&Some(Value::F64(10.0)), Quality::Good));

        // The connection that reads the input goes away: nothing is said from old values.
        m.unregister(&plan[1].id);
        assert!(!tick(&mut m, at(4)).iter().any(|d| d.0 == "e"));

        m.unregister(&plan[0].id);
        assert!(tick(&mut m, at(6)).is_empty());
    }

    #[test]
    fn a_filter_is_silent_when_its_input_is_gone() {
        let yaml = CHAIN.replace("of: e, function", "of: 'meter:raw', function");
        let plan = build_plan(&Config::parse(&yaml).unwrap()).unwrap();
        let mut m = Mapper::new(&plan).unwrap();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        tick(&mut m, at(0));
        put(&mut m, 3, 100, Quality::Good, at(0));
        assert!(tick(&mut m, at(2)).iter().any(|d| d.0 == "smooth"));
        m.unregister(&plan[1].id);
        assert!(!tick(&mut m, at(4)).iter().any(|d| d.0 == "smooth"));
    }

    const TRIGGERED: &str = "
node: { id: e, enterprise: x, site: y, hierarchy: [asset] }
sinks: [{ id: j, type: mqtt-json, url: 'mqtt://127.0.0.1:1883', queue: { overflow: drop_oldest } }]
connections:
  - id: c
    connector: sim
    asset: a
    points:
      - { path: force, address: 'counter', type: int16 }
      - { path: done, address: 'counter', type: int16 }
      - { path: cycle, type: int16, sample: { of: force, on: done } }
";

    #[test]
    fn a_sample_is_taken_one_tick_after_each_rising_edge() {
        let config = Config::parse(TRIGGERED).unwrap();
        let mut m = Mapper::new(&build_plan(&config).unwrap()).unwrap();
        let now = Instant::now();
        let step = |m: &mut Mapper, force: i64, done: i64, quality: Quality| {
            put(m, 0, force, Quality::Good, now);
            put(m, 1, done, quality, now);
            let first = tick(m, now).len();
            let due = tick(m, now);
            assert_eq!(first, 0, "it waits one tick");
            due.first().map(|d| d.1.clone())
        };
        assert_eq!(step(&mut m, 10, 1, Quality::Good), None, "first reading");
        assert_eq!(step(&mut m, 11, 0, Quality::Good), None, "falling");
        assert_eq!(
            step(&mut m, 12, 1, Quality::Good),
            Some(Some(Value::I16(12)))
        );
        assert_eq!(step(&mut m, 13, 1, Quality::Good), None, "no change");
        assert_eq!(step(&mut m, 14, 0, Quality::Bad), None);
        assert_eq!(step(&mut m, 15, 1, Quality::Good), None, "back from bad");
        assert_eq!(step(&mut m, 16, 0, Quality::Good), None);
        assert_eq!(
            step(&mut m, 12, 1, Quality::Good),
            Some(Some(Value::I16(12)))
        );
    }

    const ACROSS: &str = "
node: { id: e, enterprise: x, site: y, hierarchy: [asset] }
sinks: [{ id: j, type: mqtt-json, url: 'mqtt://127.0.0.1:1883', queue: { overflow: drop_oldest } }]
connections:
  - id: line
    connector: sim
    asset: a
    points:
      - { path: per_part, type: float64, expression: '[meter:power] / parts' }
      - { path: mean, type: float64, aggregate: { of: 'meter:power', function: mean, window_s: 60 } }
      - { path: parts, address: 'counter', type: int16 }
  - id: meter
    connector: sim
    asset: m
    points:
      - { path: power, address: 'counter', type: int16 }
";

    #[test]
    fn inputs_of_another_connection_survive_its_restart() {
        let plan = build_plan(&Config::parse(ACROSS).unwrap()).unwrap();
        // The connection that uses the input is registered before the one that reads it.
        let mut m = Mapper::new(&plan).unwrap();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        tick(&mut m, at(0));
        put(&mut m, 0, 2, Quality::Good, at(0));
        put(&mut m, 3, 10, Quality::Good, at(0));
        let due = tick(&mut m, at(2));
        assert_eq!(
            of(&due, "per_part"),
            (&Some(Value::F64(5.0)), Quality::Good)
        );
        m.register(&plan[1]);
        assert!(
            !tick(&mut m, at(4)).iter().any(|d| d.0 == "per_part"),
            "not read again yet"
        );
        put(&mut m, 3, 30, Quality::Good, at(4));
        let due = tick(&mut m, at(61));
        assert_eq!(of(&due, "mean"), (&Some(Value::F64(20.0)), Quality::Good));
        assert_eq!(
            of(&due, "per_part"),
            (&Some(Value::F64(15.0)), Quality::Good)
        );
    }

    #[test]
    fn an_input_of_another_connection_must_exist_there() {
        for (from, to) in [
            ("[meter:power] / parts", "[meter:nothing] / parts"),
            ("[meter:power] / parts", "[other:power] / parts"),
            ("of: 'meter:power'", "of: 'meter:'"),
            ("of: 'meter:power'", "of: ':power'"),
        ] {
            let yaml = ACROSS.replacen(from, to, 1);
            assert_ne!(yaml, ACROSS, "{from}");
            assert!(Config::parse(&yaml).is_err(), "{to}");
        }
    }

    #[test]
    fn a_sample_that_cannot_work_is_refused() {
        for (from, to) in [
            ("on: done }", "on: nothing }"),
            ("on: done }", "on: done, edge: up }"),
            ("of: force,", "of: cycle,"),
            ("path: cycle, type: int16", "path: cycle, type: int32"),
            ("on: done } }", "on: done }, deadband: { abs: 1 } }"),
            ("on: done } }", "on: done }, heartbeat_s: 5 }"),
        ] {
            let yaml = TRIGGERED.replacen(from, to, 1);
            assert_ne!(yaml, TRIGGERED, "{from}");
            assert!(Config::parse(&yaml).is_err(), "{to}");
        }
    }

    #[test]
    fn derived_points_are_not_read_and_are_refused_when_they_cannot_work() {
        let plan = build_plan(&Config::parse(YAML).unwrap()).unwrap();
        assert_eq!((plan[0].specs.len(), plan[0].derived.len()), (2, 4));
        for (from, to) in [
            ("'[temp/c] > 50'", "'hot > 50'"),
            ("'[temp/c] > 50'", "'nothing > 50'"),
            ("'[temp/c] > 50'", "'1 +'"),
            ("function: mean", "function: median"),
            ("window_s: 60 } }", "window_s: 0 } }"),
            ("path: hot, type: bool,", "path: hot, type: string,"),
            (
                "path: hot, type: bool,",
                "path: hot, type: bool, address: counter,",
            ),
            ("path: hot, type: bool,", "path: hot, type: bool, bit: 1,"),
            ("path: load, address: 'counter',", "path: load,"),
        ] {
            let yaml = YAML.replacen(from, to, 1);
            assert_ne!(yaml, YAML, "{from}");
            assert!(Config::parse(&yaml).is_err(), "{to}");
        }
    }
}
