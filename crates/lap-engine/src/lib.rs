use std::sync::Arc;

use serde::{Deserialize, Serialize};
use telemetry_engine::{LapHistoryEntry, TelemetrySnapshot};

const NORMALIZED_REFERENCE_POINTS: usize = 2_001;
const MAX_MINI_SECTORS: usize = 200;
const MAX_CURRENT_LAP_POINTS: usize = 32_000;
const MAX_CURRENT_LAP_EVENTS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReferenceMode {
    PersonalBest,
    SessionBest,
    BestValidLap,
    LastLap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PerformanceMode {
    Eco,
    Normal,
    HighRefresh,
}

impl PerformanceMode {
    pub fn telemetry_hz(self) -> u64 {
        match self {
            Self::Eco => 50,
            Self::Normal | Self::HighRefresh => 100,
        }
    }

    pub fn render_fps(self) -> u64 {
        match self {
            Self::Eco => 30,
            Self::Normal => 60,
            Self::HighRefresh => 120,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LapEngineConfig {
    pub reference_mode: ReferenceMode,
    pub mini_sectors: u16,
    pub brake_threshold: f64,
    pub throttle_threshold: f64,
    pub event_match_tolerance_m: f64,
    pub min_reference_points: usize,
}

impl Default for LapEngineConfig {
    fn default() -> Self {
        Self {
            reference_mode: ReferenceMode::PersonalBest,
            mini_sectors: 40,
            brake_threshold: 0.10,
            throttle_threshold: 0.10,
            event_match_tolerance_m: 80.0,
            min_reference_points: 20,
        }
    }
}

impl LapEngineConfig {
    fn normalized(mut self) -> Self {
        self.mini_sectors = self.mini_sectors.clamp(1, MAX_MINI_SECTORS as u16);
        self.brake_threshold = normalized_threshold(self.brake_threshold, 0.10);
        self.throttle_threshold = normalized_threshold(self.throttle_threshold, 0.10);
        self.event_match_tolerance_m = if self.event_match_tolerance_m.is_finite() {
            self.event_match_tolerance_m.clamp(0.0, 10_000.0)
        } else {
            80.0
        };
        self.min_reference_points = self.min_reference_points.clamp(2, MAX_CURRENT_LAP_POINTS);
        self
    }
}

fn normalized_threshold(value: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        fallback
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ReferencePoint {
    pub progress: f64,
    pub time_seconds: f64,
    pub throttle: f64,
    pub brake: f64,
    pub speed_kph: f64,
    pub gear: i32,
    pub steering: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DrivingEventKind {
    BrakeStart,
    BrakeRelease,
    ThrottleStart,
    FullThrottle,
    GearUp,
    GearDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DrivingEvent {
    pub kind: DrivingEventKind,
    pub progress: f64,
    pub distance_m: Option<f64>,
    pub time_seconds: f64,
    pub speed_kph: f64,
    pub gear: i32,
    pub input_value: f64,
}

impl ReferencePoint {
    /// Whether this point contains finite telemetry within physical input ranges.
    pub fn is_valid(&self) -> bool {
        [
            self.progress,
            self.time_seconds,
            self.throttle,
            self.brake,
            self.speed_kph,
            self.steering,
        ]
        .iter()
        .all(|value| value.is_finite())
            && (0.0..=1.0).contains(&self.progress)
            && self.time_seconds >= 0.0
            && (0.0..=1.0).contains(&self.throttle)
            && (0.0..=1.0).contains(&self.brake)
            && self.speed_kph >= 0.0
            && (-1.0..=1.0).contains(&self.steering)
    }

    pub fn from_snapshot(snapshot: TelemetrySnapshot) -> Option<Self> {
        Some(Self {
            progress: snapshot.lap_progress?,
            time_seconds: snapshot.lap_time_seconds?,
            throttle: snapshot.throttle,
            brake: snapshot.brake,
            speed_kph: snapshot.speed_kph,
            gear: gear_number(snapshot.gear),
            steering: snapshot.steering,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReferenceLap {
    pub total_time_seconds: f64,
    pub points: Vec<ReferencePoint>,
    pub events: Vec<DrivingEvent>,
    pub brake_threshold: f64,
    pub throttle_threshold: f64,
}

impl ReferenceLap {
    pub fn new(total_time_seconds: f64, points: Vec<ReferencePoint>) -> Option<Self> {
        Self::from_points(total_time_seconds, points, 0.10, 0.10)
    }

    pub fn from_points(
        total_time_seconds: f64,
        mut points: Vec<ReferencePoint>,
        brake_threshold: f64,
        throttle_threshold: f64,
    ) -> Option<Self> {
        if !total_time_seconds.is_finite() || total_time_seconds <= 0.0 {
            return None;
        }
        if !brake_threshold.is_finite()
            || !throttle_threshold.is_finite()
            || !(0.0..=1.0).contains(&brake_threshold)
            || !(0.0..=1.0).contains(&throttle_threshold)
        {
            return None;
        }

        points.retain(ReferencePoint::is_valid);
        points.sort_by(|a, b| a.progress.total_cmp(&b.progress));
        points.dedup_by(|a, b| (a.progress - b.progress).abs() < f64::EPSILON);

        if points.len() < 2
            || points
                .last()
                .zip(points.first())
                .is_none_or(|(last, first)| last.progress - first.progress < 0.90)
            || points
                .iter()
                .any(|point| point.time_seconds > total_time_seconds)
            || points
                .windows(2)
                .any(|pair| pair[0].time_seconds > pair[1].time_seconds)
        {
            return None;
        }

        let points = normalize_reference_points(&points);

        let events = driving_events_from_points(&points, brake_threshold, throttle_threshold);

        Some(Self {
            total_time_seconds,
            points,
            events,
            brake_threshold,
            throttle_threshold,
        })
    }

    pub fn sample_at(&self, progress: f64) -> Option<ReferencePoint> {
        if !progress.is_finite() || self.points.len() < 2 {
            return None;
        }
        let progress = progress.clamp(0.0, 1.0);
        let max_index = self.points.len().checked_sub(1)?;
        let scaled = progress * max_index as f64;
        let lower = scaled.floor() as usize;
        let upper = scaled.ceil() as usize;
        let before = self.points[lower.min(max_index)];
        let after = self.points[upper.min(max_index)];

        let span = after.progress - before.progress;
        if span <= f64::EPSILON {
            return Some(before);
        }

        let amount = (progress - before.progress) / span;
        Some(ReferencePoint {
            progress,
            time_seconds: lerp(before.time_seconds, after.time_seconds, amount),
            throttle: lerp(before.throttle, after.throttle, amount),
            brake: lerp(before.brake, after.brake, amount),
            speed_kph: lerp(before.speed_kph, after.speed_kph, amount),
            gear: if amount < 0.5 {
                before.gear
            } else {
                after.gear
            },
            steering: lerp(before.steering, after.steering, amount),
        })
    }

    pub fn threshold_crossing_progress(
        &self,
        value: impl Fn(ReferencePoint) -> f64,
        threshold: f64,
    ) -> Option<f64> {
        if !threshold.is_finite() {
            return None;
        }
        self.points.windows(2).find_map(|pair| {
            let before = value(pair[0]);
            let after = value(pair[1]);
            if !before.is_finite() || !after.is_finite() || before >= threshold || after < threshold
            {
                return None;
            }

            let span = after - before;
            if span <= f64::EPSILON {
                return Some(pair[1].progress);
            }

            let amount = (threshold - before) / span;
            Some(lerp(pair[0].progress, pair[1].progress, amount))
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MiniSectorState {
    Gain,
    Neutral,
    Loss,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MiniSectorResult {
    pub index: u16,
    pub current_time_seconds: f64,
    pub reference_time_seconds: f64,
    pub delta_seconds: f64,
    pub state: MiniSectorState,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LapAnalysis {
    pub delta_seconds: Option<f64>,
    pub predicted_lap_seconds: Option<f64>,
    pub session_best_seconds: Option<f64>,
    pub personal_best_seconds: Option<f64>,
    pub reference_lap_seconds: Option<f64>,
    pub mini_sector_index: Option<u16>,
    pub mini_sector_delta_seconds: Option<f64>,
    pub brake_hint_meters: Option<f64>,
    pub throttle_hint_meters: Option<f64>,
    pub speed_hint_kph: Option<f64>,
    pub reference_gear: Option<i32>,
    pub reference_steering: Option<f64>,
    pub mini_sector_history: Arc<[MiniSectorResult]>,
    pub reference_throttle: Option<f64>,
    pub reference_brake: Option<f64>,
    pub reference_speed_kph: Option<f64>,
    pub lap_history: std::sync::Arc<[LapHistoryEntry]>,
}

impl LapAnalysis {
    pub fn apply_to(self, snapshot: &mut TelemetrySnapshot) {
        snapshot.delta_seconds = self.delta_seconds;
        snapshot.predicted_lap_seconds = self.predicted_lap_seconds;
        snapshot.session_best_seconds = self.session_best_seconds;
        snapshot.personal_best_seconds = self.personal_best_seconds;
        snapshot.reference_lap_seconds = self.reference_lap_seconds;
        snapshot.mini_sector_index = self.mini_sector_index;
        snapshot.mini_sector_delta_seconds = self.mini_sector_delta_seconds;
        snapshot.brake_hint_meters = self.brake_hint_meters;
        snapshot.throttle_hint_meters = self.throttle_hint_meters;
        snapshot.speed_hint_kph = self.speed_hint_kph;
        snapshot.reference_gear = self.reference_gear;
        snapshot.reference_steering = self.reference_steering;
        snapshot.reference_throttle = self.reference_throttle;
        snapshot.reference_brake = self.reference_brake;
        snapshot.reference_speed_kph = self.reference_speed_kph;
        snapshot.lap_history = self.lap_history;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct SessionMarker {
    session_kind: lmu_telemetry::SessionKind,
    game_phase: lmu_telemetry::GamePhase,
    player_slot_id: i32,
    lap_number: i32,
    session_elapsed_seconds: f64,
    lap_time_seconds: Option<f64>,
}

impl SessionMarker {
    fn from_snapshot(snapshot: TelemetrySnapshot) -> Self {
        Self {
            session_kind: snapshot.session_kind,
            game_phase: snapshot.game_phase,
            player_slot_id: snapshot.player_slot_id,
            lap_number: snapshot.lap_number,
            session_elapsed_seconds: snapshot.session_elapsed_seconds,
            lap_time_seconds: snapshot.lap_time_seconds,
        }
    }

    fn starts_new_session(self, previous: Self) -> bool {
        self.session_kind != previous.session_kind
            || self.player_slot_id != previous.player_slot_id
            || self.lap_number < previous.lap_number
            || self.session_elapsed_seconds + 1.0 < previous.session_elapsed_seconds
            || self
                .lap_time_seconds
                .zip(previous.lap_time_seconds)
                .is_some_and(|(current_lap_time, previous_lap_time)| {
                    self.lap_number == previous.lap_number
                        && current_lap_time + 1.0 < previous_lap_time
                })
            || (previous.game_phase == lmu_telemetry::GamePhase::SessionOver
                && self.game_phase == lmu_telemetry::GamePhase::GreenFlag)
    }
}

#[derive(Debug, Clone)]
pub struct LapEngine {
    config: LapEngineConfig,
    session_marker: Option<SessionMarker>,
    current_lap_number: Option<i32>,
    current_points: Vec<ReferencePoint>,
    current_events: Vec<DrivingEvent>,
    previous_brake: f64,
    previous_throttle: f64,
    previous_gear: i32,
    previous_full_throttle: bool,
    previous_mini_sector_index: Option<u16>,
    previous_boundary_delta: Option<f64>,
    completed_mini_sector_delta: Option<f64>,
    completed_mini_sectors: Vec<MiniSectorResult>,
    completed_mini_sector_snapshot: Arc<[MiniSectorResult]>,
    lap_history: std::collections::VecDeque<LapHistoryEntry>,
    lap_history_snapshot: Arc<[LapHistoryEntry]>,
    current_lap_valid: bool,
    last_lap: Option<ReferenceLap>,
    last_valid_lap: Option<ReferenceLap>,
    best_valid_lap: Option<ReferenceLap>,
    session_best: Option<ReferenceLap>,
    personal_best: Option<ReferenceLap>,
    pending_personal_best: Option<ReferenceLap>,
}

impl LapEngine {
    pub fn new(config: LapEngineConfig) -> Self {
        let config = config.normalized();
        Self {
            config,
            session_marker: None,
            current_lap_number: None,
            current_points: Vec::with_capacity(2_000),
            current_events: Vec::with_capacity(128),
            previous_brake: 0.0,
            previous_throttle: 0.0,
            previous_gear: 0,
            previous_full_throttle: false,
            previous_mini_sector_index: None,
            previous_boundary_delta: None,
            completed_mini_sector_delta: None,
            completed_mini_sectors: Vec::with_capacity(MAX_MINI_SECTORS),
            completed_mini_sector_snapshot: Arc::from(Vec::new()),
            lap_history: std::collections::VecDeque::with_capacity(10),
            lap_history_snapshot: Arc::from(Vec::new()),
            current_lap_valid: false,
            last_lap: None,
            last_valid_lap: None,
            best_valid_lap: None,
            session_best: None,
            personal_best: None,
            pending_personal_best: None,
        }
    }

    pub fn with_personal_best(mut self, personal_best: Option<ReferenceLap>) -> Self {
        self.personal_best = personal_best;
        self
    }

    /// Apply timing/coaching changes without discarding the active session.
    /// Existing points and history remain valid; subsequent samples use the
    /// new thresholds and reference mode.
    pub fn update_config(&mut self, config: LapEngineConfig) {
        self.config = config.normalized();
    }

    pub fn update(&mut self, snapshot: TelemetrySnapshot) -> LapAnalysis {
        self.reset_if_new_session(&snapshot);

        if self.current_lap_number != Some(snapshot.lap_number) {
            self.finish_current_lap(&snapshot);
        }

        let sample_is_valid = is_lap_sample_valid(&snapshot);
        if !sample_is_valid {
            self.current_lap_valid = false;
        }

        if sample_is_valid {
            self.record_driving_events(&snapshot);
        }

        let progress = snapshot.lap_progress;
        let lap_time = snapshot.lap_time_seconds;
        let mini_sector_index = progress.map(|progress| self.mini_sector_index(progress));
        let (
            reference_lap_seconds,
            reference_point,
            delta,
            predicted,
            brake_hint_meters,
            throttle_hint_meters,
            speed_hint_kph,
        ) = {
            let reference = sample_is_valid.then(|| self.selected_reference()).flatten();
            let reference_point = progress
                .and_then(|progress| reference.and_then(|reference| reference.sample_at(progress)));
            let delta = lap_time
                .zip(reference_point)
                .map(|(lap_time, reference_point)| lap_time - reference_point.time_seconds);
            let predicted = reference
                .zip(delta)
                .map(|(reference, delta)| reference.total_time_seconds + delta);
            let brake_hint_meters = self.event_hint_meters(
                reference,
                snapshot.track_length_m,
                DrivingEventKind::BrakeStart,
            );
            let throttle_hint_meters = self.event_hint_meters(
                reference,
                snapshot.track_length_m,
                DrivingEventKind::ThrottleStart,
            );
            let speed_hint_kph = reference_point.map(|point| point.speed_kph - snapshot.speed_kph);

            (
                reference.map(|lap| lap.total_time_seconds),
                reference_point,
                delta,
                predicted,
                brake_hint_meters,
                throttle_hint_meters,
                speed_hint_kph,
            )
        };

        if sample_is_valid {
            self.record_mini_sector_delta(mini_sector_index, lap_time, reference_point, delta);
            self.record_point(snapshot);
        }

        LapAnalysis {
            delta_seconds: delta,
            predicted_lap_seconds: predicted,
            session_best_seconds: self.session_best.as_ref().map(|lap| lap.total_time_seconds),
            personal_best_seconds: self
                .personal_best
                .as_ref()
                .map(|lap| lap.total_time_seconds),
            reference_lap_seconds,
            mini_sector_index,
            mini_sector_delta_seconds: self.completed_mini_sector_delta,
            brake_hint_meters,
            throttle_hint_meters,
            speed_hint_kph,
            reference_gear: reference_point.map(|point| point.gear),
            reference_steering: reference_point.map(|point| point.steering),
            mini_sector_history: Arc::clone(&self.completed_mini_sector_snapshot),
            reference_throttle: reference_point.map(|point| point.throttle),
            reference_brake: reference_point.map(|point| point.brake),
            reference_speed_kph: reference_point.map(|point| point.speed_kph),
            lap_history: Arc::clone(&self.lap_history_snapshot),
        }
    }

    pub fn session_best(&self) -> Option<&ReferenceLap> {
        self.session_best.as_ref()
    }

    pub fn personal_best(&self) -> Option<&ReferenceLap> {
        self.personal_best.as_ref()
    }

    pub fn take_new_personal_best(&mut self) -> Option<ReferenceLap> {
        self.pending_personal_best.take()
    }

    fn finish_current_lap(&mut self, snapshot: &TelemetrySnapshot) {
        let lap_time = self
            .current_points
            .last()
            .map(|point| point.time_seconds)
            .or_else(|| official_last_lap_time(snapshot));
        if let Some(lap_number) = self.current_lap_number {
            let delta_to_best = lap_time
                .zip(self.session_best.as_ref())
                .map(|(time, best)| time - best.total_time_seconds);
            if self.lap_history.len() == 10 {
                self.lap_history.pop_front();
            }
            self.lap_history.push_back(LapHistoryEntry {
                lap: lap_number,
                time_seconds: lap_time,
                valid: self.current_lap_valid,
                delta_to_best,
            });
            self.lap_history_snapshot =
                Arc::from(self.lap_history.iter().cloned().collect::<Vec<_>>());
        }

        if let Some(lap_time) = lap_time {
            if self.current_points.len() >= self.config.min_reference_points {
                if let Some(mut lap) = ReferenceLap::from_points(
                    lap_time,
                    self.current_points.clone(),
                    self.config.brake_threshold,
                    self.config.throttle_threshold,
                ) {
                    lap.events = self.current_events.clone();
                    self.last_lap = Some(lap.clone());
                    if self.current_lap_valid {
                        self.last_valid_lap = Some(lap.clone());
                        if is_better(&self.best_valid_lap, &lap) {
                            self.best_valid_lap = Some(lap.clone());
                        }
                        if is_better(&self.session_best, &lap) {
                            self.session_best = Some(lap.clone());
                        }
                        if is_better(&self.personal_best, &lap) {
                            self.personal_best = Some(lap.clone());
                            self.pending_personal_best = Some(lap);
                        }
                    }
                }
            }
        }

        self.current_lap_number = Some(snapshot.lap_number);
        self.current_points.clear();
        self.current_events.clear();
        self.previous_brake = snapshot.brake;
        self.previous_throttle = snapshot.throttle;
        self.previous_gear = gear_number(snapshot.gear);
        self.previous_full_throttle = snapshot.throttle >= 0.98;
        self.previous_mini_sector_index = None;
        self.previous_boundary_delta = None;
        self.completed_mini_sector_delta = None;
        self.completed_mini_sectors.clear();
        self.completed_mini_sector_snapshot = Arc::from(Vec::new());
        self.current_lap_valid = is_lap_sample_valid(snapshot);
    }

    fn record_point(&mut self, snapshot: TelemetrySnapshot) {
        if let Some(point) = ReferencePoint::from_snapshot(snapshot) {
            if self
                .current_points
                .last()
                .is_none_or(|last| point.progress > last.progress)
            {
                if self.current_points.len() >= MAX_CURRENT_LAP_POINTS {
                    self.current_points = self.current_points.drain(..).step_by(2).collect();
                }
                self.current_points.push(point);
            }
        }
    }

    fn record_driving_events(&mut self, snapshot: &TelemetrySnapshot) {
        if crossed_up(
            self.previous_brake,
            snapshot.brake,
            self.config.brake_threshold,
        ) {
            self.push_event(snapshot, DrivingEventKind::BrakeStart, snapshot.brake);
        }
        if crossed_down(
            self.previous_brake,
            snapshot.brake,
            self.config.brake_threshold,
        ) {
            self.push_event(snapshot, DrivingEventKind::BrakeRelease, snapshot.brake);
        }
        if crossed_up(
            self.previous_throttle,
            snapshot.throttle,
            self.config.throttle_threshold,
        ) {
            self.push_event(snapshot, DrivingEventKind::ThrottleStart, snapshot.throttle);
        }
        let full_throttle = snapshot.throttle >= 0.98;
        if !self.previous_full_throttle && full_throttle {
            self.push_event(snapshot, DrivingEventKind::FullThrottle, snapshot.throttle);
        }
        let gear = gear_number(snapshot.gear);
        if gear > self.previous_gear {
            self.push_event(snapshot, DrivingEventKind::GearUp, snapshot.throttle);
        } else if gear < self.previous_gear {
            self.push_event(snapshot, DrivingEventKind::GearDown, snapshot.throttle);
        }

        self.previous_brake = snapshot.brake;
        self.previous_throttle = snapshot.throttle;
        self.previous_full_throttle = full_throttle;
        self.previous_gear = gear;
    }

    fn push_event(
        &mut self,
        snapshot: &TelemetrySnapshot,
        kind: DrivingEventKind,
        input_value: f64,
    ) {
        let Some(progress) = snapshot.lap_progress else {
            return;
        };
        let event = DrivingEvent {
            kind,
            progress,
            distance_m: snapshot.lap_distance_m,
            time_seconds: snapshot.lap_time_seconds.unwrap_or_default(),
            speed_kph: snapshot.speed_kph,
            gear: gear_number(snapshot.gear),
            input_value,
        };
        if self.current_events.len() == MAX_CURRENT_LAP_EVENTS {
            self.current_events.remove(0);
        }
        self.current_events.push(event);
    }

    fn record_mini_sector_delta(
        &mut self,
        index: Option<u16>,
        lap_time: Option<f64>,
        reference_point: Option<ReferencePoint>,
        delta: Option<f64>,
    ) {
        let Some(index) = index else {
            return;
        };

        let Some(delta) = delta else {
            self.previous_mini_sector_index = Some(index);
            return;
        };

        if self.previous_mini_sector_index.is_none() {
            self.previous_boundary_delta = Some(delta);
        } else if self
            .previous_mini_sector_index
            .is_some_and(|previous| index > previous)
        {
            let own_delta = self
                .previous_boundary_delta
                .map(|previous| delta - previous)
                .unwrap_or(delta);
            self.completed_mini_sector_delta = Some(own_delta);
            self.previous_boundary_delta = Some(delta);
            if self.completed_mini_sectors.len() < MAX_MINI_SECTORS {
                self.completed_mini_sectors.push(MiniSectorResult {
                    index: index.saturating_sub(1),
                    current_time_seconds: lap_time.unwrap_or_default(),
                    reference_time_seconds: reference_point
                        .map(|point| point.time_seconds)
                        .unwrap_or_default(),
                    delta_seconds: own_delta,
                    state: mini_sector_state(own_delta),
                });
                self.completed_mini_sector_snapshot =
                    Arc::from(self.completed_mini_sectors.clone());
            }
        }

        self.previous_mini_sector_index = Some(index);
    }

    fn selected_reference(&self) -> Option<&ReferenceLap> {
        match self.config.reference_mode {
            ReferenceMode::PersonalBest => self
                .personal_best
                .as_ref()
                .or(self.session_best.as_ref())
                .or(self.last_valid_lap.as_ref()),
            ReferenceMode::SessionBest => self
                .session_best
                .as_ref()
                .or(self.personal_best.as_ref())
                .or(self.last_valid_lap.as_ref()),
            ReferenceMode::BestValidLap => self
                .best_valid_lap
                .as_ref()
                .or(self.session_best.as_ref())
                .or(self.personal_best.as_ref()),
            ReferenceMode::LastLap => self
                .last_lap
                .as_ref()
                .or(self.session_best.as_ref())
                .or(self.personal_best.as_ref()),
        }
    }

    fn mini_sector_index(&self, progress: f64) -> u16 {
        let mini_sectors = self.config.mini_sectors.max(1);
        ((progress.clamp(0.0, 0.999_999) * f64::from(mini_sectors)).floor() as u16)
            .min(mini_sectors - 1)
    }

    fn event_hint_meters(
        &self,
        reference: Option<&ReferenceLap>,
        track_length_m: Option<f64>,
        kind: DrivingEventKind,
    ) -> Option<f64> {
        let current_event = self
            .current_events
            .iter()
            .rev()
            .find(|event| event.kind == kind)?;
        let reference_event = matching_reference_event(reference?, current_event)?;
        let track_length_m = track_length_m?;
        let delta_meters = (reference_event.progress - current_event.progress) * track_length_m;
        if delta_meters.abs() > self.config.event_match_tolerance_m {
            return None;
        }

        Some(delta_meters)
    }

    fn reset_if_new_session(&mut self, snapshot: &TelemetrySnapshot) {
        let marker = SessionMarker::from_snapshot(snapshot.clone());
        if self
            .session_marker
            .is_some_and(|previous| marker.starts_new_session(previous))
        {
            self.reset_session();
        }
        self.session_marker = Some(marker);
    }

    fn reset_session(&mut self) {
        self.current_lap_number = None;
        self.current_points.clear();
        self.current_events.clear();
        self.previous_brake = 0.0;
        self.previous_throttle = 0.0;
        self.previous_gear = 0;
        self.previous_full_throttle = false;
        self.previous_mini_sector_index = None;
        self.previous_boundary_delta = None;
        self.completed_mini_sector_delta = None;
        self.completed_mini_sectors.clear();
        self.completed_mini_sector_snapshot = Arc::from(Vec::new());
        self.lap_history.clear();
        self.lap_history_snapshot = Arc::from(Vec::new());
        self.current_lap_valid = false;
        self.last_lap = None;
        self.last_valid_lap = None;
        self.best_valid_lap = None;
        self.session_best = None;
    }
}

fn official_last_lap_time(snapshot: &TelemetrySnapshot) -> Option<f64> {
    snapshot
        .field
        .iter()
        .find(|car| car.is_player || car.slot_id == snapshot.player_slot_id)
        .and_then(|car| car.last_lap_seconds)
        .filter(|time| time.is_finite() && *time > 0.0)
}

impl Default for LapEngine {
    fn default() -> Self {
        Self::new(LapEngineConfig::default())
    }
}

fn normalize_reference_points(points: &[ReferencePoint]) -> Vec<ReferencePoint> {
    let mut normalized = Vec::with_capacity(NORMALIZED_REFERENCE_POINTS);
    for index in 0..NORMALIZED_REFERENCE_POINTS {
        let progress = index as f64 / (NORMALIZED_REFERENCE_POINTS - 1) as f64;
        normalized.push(interpolate_points(points, progress));
    }
    normalized
}

fn driving_events_from_points(
    points: &[ReferencePoint],
    brake_threshold: f64,
    throttle_threshold: f64,
) -> Vec<DrivingEvent> {
    let mut events = Vec::new();
    let mut previous_brake = points.first().map(|point| point.brake).unwrap_or_default();
    let mut previous_throttle = points
        .first()
        .map(|point| point.throttle)
        .unwrap_or_default();
    let mut previous_full_throttle = previous_throttle >= 0.98;
    let mut previous_gear = points.first().map(|point| point.gear).unwrap_or_default();

    for point in points.iter().copied().skip(1) {
        if crossed_up(previous_brake, point.brake, brake_threshold) {
            events.push(event_from_point(
                point,
                DrivingEventKind::BrakeStart,
                point.brake,
            ));
        }
        if crossed_down(previous_brake, point.brake, brake_threshold) {
            events.push(event_from_point(
                point,
                DrivingEventKind::BrakeRelease,
                point.brake,
            ));
        }
        if crossed_up(previous_throttle, point.throttle, throttle_threshold) {
            events.push(event_from_point(
                point,
                DrivingEventKind::ThrottleStart,
                point.throttle,
            ));
        }
        let full_throttle = point.throttle >= 0.98;
        if !previous_full_throttle && full_throttle {
            events.push(event_from_point(
                point,
                DrivingEventKind::FullThrottle,
                point.throttle,
            ));
        }
        if point.gear > previous_gear {
            events.push(event_from_point(
                point,
                DrivingEventKind::GearUp,
                point.throttle,
            ));
        } else if point.gear < previous_gear {
            events.push(event_from_point(
                point,
                DrivingEventKind::GearDown,
                point.throttle,
            ));
        }

        previous_brake = point.brake;
        previous_throttle = point.throttle;
        previous_full_throttle = full_throttle;
        previous_gear = point.gear;
    }

    events
}

fn event_from_point(
    point: ReferencePoint,
    kind: DrivingEventKind,
    input_value: f64,
) -> DrivingEvent {
    DrivingEvent {
        kind,
        progress: point.progress,
        distance_m: None,
        time_seconds: point.time_seconds,
        speed_kph: point.speed_kph,
        gear: point.gear,
        input_value,
    }
}

fn matching_reference_event<'a>(
    reference: &'a ReferenceLap,
    current: &DrivingEvent,
) -> Option<&'a DrivingEvent> {
    reference
        .events
        .iter()
        .filter(|event| event.kind == current.kind)
        .map(|event| ((event.progress - current.progress).abs(), event))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, event)| event)
}

fn crossed_up(previous: f64, current: f64, threshold: f64) -> bool {
    previous < threshold && current >= threshold
}

fn crossed_down(previous: f64, current: f64, threshold: f64) -> bool {
    previous >= threshold && current < threshold
}

fn mini_sector_state(delta_seconds: f64) -> MiniSectorState {
    if delta_seconds <= -0.01 {
        MiniSectorState::Gain
    } else if delta_seconds >= 0.01 {
        MiniSectorState::Loss
    } else {
        MiniSectorState::Neutral
    }
}

fn interpolate_points(points: &[ReferencePoint], progress: f64) -> ReferencePoint {
    let first = points[0];
    let last = points[points.len() - 1];

    if progress <= first.progress {
        return ReferencePoint { progress, ..first };
    }
    if progress >= last.progress {
        return ReferencePoint { progress, ..last };
    }

    let upper = points.partition_point(|point| point.progress < progress);
    let before = points[upper.saturating_sub(1)];
    let after = points[upper];
    let span = after.progress - before.progress;
    if span <= f64::EPSILON {
        return ReferencePoint { progress, ..before };
    }

    let amount = (progress - before.progress) / span;
    ReferencePoint {
        progress,
        time_seconds: lerp(before.time_seconds, after.time_seconds, amount),
        throttle: lerp(before.throttle, after.throttle, amount),
        brake: lerp(before.brake, after.brake, amount),
        speed_kph: lerp(before.speed_kph, after.speed_kph, amount),
        gear: if amount < 0.5 {
            before.gear
        } else {
            after.gear
        },
        steering: lerp(before.steering, after.steering, amount),
    }
}

fn is_lap_sample_valid(snapshot: &TelemetrySnapshot) -> bool {
    snapshot.game_phase == lmu_telemetry::GamePhase::GreenFlag
        && !snapshot.in_pits
        && !snapshot.in_garage
        && snapshot.lap_invalidated != Some(true)
        && snapshot
            .lap_time_seconds
            .is_some_and(|time| time.is_finite() && time >= 0.0)
        && snapshot
            .lap_progress
            .is_some_and(|progress| progress.is_finite())
}

fn is_better(current: &Option<ReferenceLap>, candidate: &ReferenceLap) -> bool {
    current
        .as_ref()
        .is_none_or(|current| candidate.total_time_seconds < current.total_time_seconds)
}

fn gear_number(gear: lmu_telemetry::Gear) -> i32 {
    match gear {
        lmu_telemetry::Gear::Reverse => -1,
        lmu_telemetry::Gear::Neutral => 0,
        lmu_telemetry::Gear::Forward(value) => i32::from(value),
        lmu_telemetry::Gear::Unknown(value) => value,
    }
}

fn lerp(start: f64, end: f64, amount: f64) -> f64 {
    start + (end - start) * amount
}

#[cfg(test)]
mod tests {
    use super::*;
    use lmu_telemetry::Gear;

    #[test]
    fn reference_endpoints_and_outside_queries_remain_consistent() {
        let lap = reference_lap(100.0);
        assert_eq!(lap.sample_at(-0.25).unwrap().time_seconds, 0.0);
        assert_eq!(lap.sample_at(1.25).unwrap().time_seconds, 100.0);
        assert_eq!(lap.sample_at(0.0).unwrap().progress, 0.0);
        assert_eq!(lap.sample_at(1.0).unwrap().progress, 1.0);
        assert_eq!(lap.sample_at(0.5).unwrap().time_seconds, 50.0);
    }

    #[test]
    fn references_reject_backwards_times_and_samples_after_lap_completion() {
        assert!(ReferenceLap::new(
            100.0,
            vec![point(0.0, 60.0, 0.0, 0.0), point(1.0, 50.0, 0.0, 0.0)]
        )
        .is_none());
        assert!(ReferenceLap::new(
            100.0,
            vec![point(0.0, 0.0, 0.0, 0.0), point(1.0, 101.0, 0.0, 0.0)]
        )
        .is_none());
    }

    #[test]
    fn reference_construction_rejects_partial_laps() {
        assert!(ReferenceLap::new(
            100.0,
            vec![point(0.1, 10.0, 0.0, 0.0), point(0.9, 90.0, 0.0, 0.0)]
        )
        .is_none());
    }

    #[test]
    fn reference_construction_excludes_nonfinite_pedal_and_speed_samples() {
        let mut invalid = point(0.5, 50.0, 0.5, 0.0);
        invalid.speed_kph = f64::NAN;
        let lap = ReferenceLap::new(
            100.0,
            vec![
                point(0.0, 0.0, 0.0, 0.0),
                invalid,
                point(1.0, 100.0, 1.0, 0.0),
            ],
        )
        .unwrap();
        assert!(lap.points.iter().all(ReferencePoint::is_valid));
        assert!(ReferenceLap::new(100.0, vec![invalid]).is_none());
    }

    #[test]
    fn threshold_crossings_reject_invalid_thresholds_and_input_values() {
        let lap = reference_lap(100.0);
        assert!(lap
            .threshold_crossing_progress(|point| point.throttle, f64::NAN)
            .is_none());
        assert!(lap.threshold_crossing_progress(|_| f64::NAN, 0.5).is_none());
        assert!(lap
            .threshold_crossing_progress(|point| point.throttle, f64::INFINITY)
            .is_none());
        assert_eq!(
            lap.threshold_crossing_progress(|point| point.throttle, 0.25),
            Some(0.25)
        );
    }

    #[test]
    fn reference_sampling_rejects_nonfinite_progress() {
        let lap = reference_lap(100.0);
        for progress in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(lap.sample_at(progress).is_none());
        }
    }

    #[test]
    fn interpolates_reference_lap_by_progress() {
        let lap = reference_lap(100.0);
        let point = lap.sample_at(0.25).unwrap();

        assert_eq!(point.time_seconds, 25.0);
        assert_eq!(point.speed_kph, 125.0);
        assert_eq!(lap.points.len(), NORMALIZED_REFERENCE_POINTS);
    }

    #[test]
    fn computes_delta_and_predicted_lap() {
        let mut engine = LapEngine::default().with_personal_best(Some(reference_lap(100.0)));
        let analysis = engine.update(snapshot(1, 0.5, 52.0, 0.0, 0.0));

        assert_eq!(analysis.delta_seconds, Some(2.0));
        assert_eq!(analysis.predicted_lap_seconds, Some(102.0));
        assert_eq!(analysis.reference_lap_seconds, Some(100.0));
    }

    #[test]
    fn replaces_session_and_personal_best_when_lap_changes() {
        let mut engine = LapEngine::new(LapEngineConfig {
            min_reference_points: 2,
            ..LapEngineConfig::default()
        });

        engine.update(snapshot(1, 0.0, 0.0, 0.0, 0.0));
        engine.update(snapshot(1, 0.9, 90.0, 0.0, 0.0));
        engine.update(snapshot(2, 0.1, 8.0, 0.0, 0.0));

        assert_eq!(
            engine.session_best().map(|lap| lap.total_time_seconds),
            Some(90.0)
        );
        assert_eq!(
            engine.personal_best().map(|lap| lap.total_time_seconds),
            Some(90.0)
        );
        assert_eq!(
            engine
                .take_new_personal_best()
                .map(|lap| lap.total_time_seconds),
            Some(90.0)
        );
        assert!(engine.take_new_personal_best().is_none());
    }

    #[test]
    fn reports_brake_point_difference_in_meters() {
        let reference = ReferenceLap::new(
            100.0,
            vec![
                point(0.0, 0.0, 0.0, 0.0),
                point(0.40, 40.0, 0.0, 0.0),
                point(0.50, 50.0, 0.0, 0.2),
                point(1.0, 100.0, 0.0, 0.0),
            ],
        )
        .unwrap();
        let mut engine = LapEngine::new(LapEngineConfig {
            min_reference_points: 2,
            event_match_tolerance_m: 500.0,
            ..LapEngineConfig::default()
        })
        .with_personal_best(Some(reference));

        engine.update(snapshot(1, 0.35, 35.0, 0.0, 0.0));
        let analysis = engine.update(snapshot(1, 0.40, 40.0, 0.2, 0.0));

        assert!((analysis.brake_hint_meters.unwrap() - 250.0).abs() < 0.001);
    }

    #[test]
    fn maps_progress_to_mini_sector() {
        let mut engine = LapEngine::new(LapEngineConfig {
            mini_sectors: 40,
            ..LapEngineConfig::default()
        });

        let analysis = engine.update(snapshot(1, 0.5, 50.0, 0.0, 0.0));

        assert_eq!(analysis.mini_sector_index, Some(20));
    }

    #[test]
    fn reports_last_completed_mini_sector_delta() {
        let mut engine = LapEngine::new(LapEngineConfig {
            mini_sectors: 40,
            ..LapEngineConfig::default()
        })
        .with_personal_best(Some(reference_lap(100.0)));

        let first = engine.update(snapshot(1, 0.10, 11.0, 0.0, 0.0));
        let second = engine.update(snapshot(1, 0.25, 27.0, 0.0, 0.0));

        assert_eq!(first.mini_sector_delta_seconds, None);
        assert_eq!(second.mini_sector_delta_seconds, Some(1.0));
        assert_eq!(second.mini_sector_history.len(), 1);
        assert_eq!(second.mini_sector_history[0].delta_seconds, 1.0);
    }

    #[test]
    fn does_not_save_invalid_laps_as_best_references() {
        let mut engine = LapEngine::new(LapEngineConfig {
            min_reference_points: 2,
            ..LapEngineConfig::default()
        });

        engine.update(snapshot(1, 0.1, 10.0, 0.0, 0.0));
        let mut invalid = snapshot(1, 0.9, 90.0, 0.0, 0.0);
        invalid.in_pits = true;
        engine.update(invalid);
        engine.update(snapshot(2, 0.1, 8.0, 0.0, 0.0));

        assert!(engine.session_best().is_none());
        assert!(engine.personal_best().is_none());
        assert!(engine.take_new_personal_best().is_none());
    }

    #[test]
    fn valid_reference_modes_never_fall_back_to_invalid_last_lap() {
        let mut engine = LapEngine {
            last_lap: Some(reference_lap(95.0)),
            ..LapEngine::default()
        };
        engine.config.reference_mode = ReferenceMode::PersonalBest;

        assert!(engine.selected_reference().is_none());
    }

    #[test]
    fn timing_config_reload_preserves_session_state() {
        let mut engine = LapEngine {
            session_best: Some(reference_lap(90.0)),
            last_valid_lap: Some(reference_lap(91.0)),
            ..LapEngine::default()
        };
        engine.config.reference_mode = ReferenceMode::PersonalBest;

        let mut next = engine.config.clone();
        next.brake_threshold = 0.25;
        next.throttle_threshold = 0.35;
        engine.update_config(next);

        assert_eq!(engine.session_best().unwrap().total_time_seconds, 90.0);
        assert_eq!(
            engine.last_valid_lap.as_ref().unwrap().total_time_seconds,
            91.0
        );
        assert_eq!(engine.config.brake_threshold, 0.25);
        assert_eq!(engine.config.throttle_threshold, 0.35);
    }

    #[test]
    fn resets_session_state_when_lap_number_regresses() {
        let mut engine = LapEngine::new(LapEngineConfig {
            min_reference_points: 2,
            ..LapEngineConfig::default()
        });

        engine.update(snapshot(3, 0.0, 0.0, 0.0, 0.0));
        engine.update(snapshot(3, 0.9, 90.0, 0.0, 0.0));
        engine.update(snapshot(4, 0.1, 8.0, 0.0, 0.0));
        assert!(engine.session_best().is_some());

        engine.update(snapshot(1, 0.1, 4.0, 0.0, 0.0));

        assert!(engine.session_best().is_none());
    }

    #[test]
    fn invalidated_lap_does_not_update_valid_references() {
        let mut engine = LapEngine::new(LapEngineConfig {
            min_reference_points: 2,
            ..LapEngineConfig::default()
        });

        engine.update(snapshot(1, 0.1, 10.0, 0.0, 0.0));
        let mut invalid = snapshot(1, 0.9, 90.0, 0.0, 0.0);
        invalid.lap_invalidated = Some(true);
        engine.update(invalid);
        engine.update(snapshot(2, 0.1, 8.0, 0.0, 0.0));

        assert!(engine.session_best().is_none());
        assert!(engine.personal_best().is_none());
    }

    #[test]
    fn best_valid_lap_keeps_fastest_valid_lap_in_session() {
        let mut engine = LapEngine::new(LapEngineConfig {
            reference_mode: ReferenceMode::BestValidLap,
            min_reference_points: 2,
            ..LapEngineConfig::default()
        });

        engine.update(snapshot(1, 0.0, 0.0, 0.0, 0.0));
        engine.update(snapshot(1, 0.9, 90.0, 0.0, 0.0));
        engine.update(snapshot(2, 0.0, 0.0, 0.0, 0.0));
        engine.update(snapshot(2, 0.9, 95.0, 0.0, 0.0));
        let analysis = engine.update(snapshot(3, 0.5, 50.0, 0.0, 0.0));

        assert_eq!(analysis.reference_lap_seconds, Some(90.0));
        assert_eq!(analysis.delta_seconds, Some(0.0));
    }

    #[test]
    fn lap_history_survives_lap_boundaries_and_snapshot_is_cached() {
        let mut engine = LapEngine::new(LapEngineConfig {
            min_reference_points: 2,
            ..LapEngineConfig::default()
        });

        engine.update(snapshot(1, 0.1, 10.0, 0.0, 0.0));
        engine.update(snapshot(1, 0.9, 90.0, 0.0, 0.0));
        engine.update(snapshot(2, 0.1, 8.0, 0.0, 0.0));
        engine.update(snapshot(2, 0.9, 88.0, 0.0, 0.0));
        engine.update(snapshot(3, 0.1, 9.0, 0.0, 0.0));
        engine.update(snapshot(3, 0.9, 89.0, 0.0, 0.0));
        let completed = engine.update(snapshot(4, 0.1, 7.0, 0.0, 0.0));

        assert_eq!(completed.lap_history.len(), 3);
        assert_eq!(completed.lap_history[0].lap, 1);
        assert_eq!(completed.lap_history[2].lap, 3);

        let unchanged = engine.update(snapshot(4, 0.2, 14.0, 0.0, 0.0));
        assert!(Arc::ptr_eq(&completed.lap_history, &unchanged.lap_history));
    }

    #[test]
    fn matches_brake_hint_to_nearby_corner_event() {
        let reference = ReferenceLap::new(
            100.0,
            vec![
                point(0.0, 0.0, 0.0, 0.0),
                point(0.18, 18.0, 0.0, 0.0),
                point(0.20, 20.0, 0.0, 0.2),
                point(0.22, 22.0, 0.0, 0.0),
                point(0.43, 43.0, 0.0, 0.0),
                point(0.45, 45.0, 0.0, 0.2),
                point(0.47, 47.0, 0.0, 0.0),
                point(0.71, 71.0, 0.0, 0.0),
                point(0.73, 73.0, 0.0, 0.2),
                point(0.75, 75.0, 0.0, 0.0),
                point(1.0, 100.0, 0.0, 0.0),
            ],
        )
        .unwrap();
        let mut engine = LapEngine::new(LapEngineConfig {
            min_reference_points: 2,
            event_match_tolerance_m: 500.0,
            ..LapEngineConfig::default()
        })
        .with_personal_best(Some(reference));

        engine.update(snapshot(1, 0.46, 46.0, 0.0, 0.0));
        let analysis = engine.update(snapshot(1, 0.48, 48.0, 0.2, 0.0));

        assert!((analysis.brake_hint_meters.unwrap() + 200.0).abs() < 25.0);
    }

    #[test]
    fn ignores_reference_events_outside_corner_tolerance() {
        let reference = ReferenceLap::new(
            100.0,
            vec![
                point(0.0, 0.0, 0.0, 0.0),
                point(0.18, 18.0, 0.0, 0.0),
                point(0.20, 20.0, 0.0, 0.2),
                point(1.0, 100.0, 0.0, 0.0),
            ],
        )
        .unwrap();
        let mut engine = LapEngine::new(LapEngineConfig {
            min_reference_points: 2,
            event_match_tolerance_m: 50.0,
            ..LapEngineConfig::default()
        })
        .with_personal_best(Some(reference));

        engine.update(snapshot(1, 0.44, 44.0, 0.0, 0.0));
        let analysis = engine.update(snapshot(1, 0.46, 46.0, 0.2, 0.0));

        assert_eq!(analysis.brake_hint_meters, None);
    }

    fn reference_lap(total_time_seconds: f64) -> ReferenceLap {
        ReferenceLap::new(
            total_time_seconds,
            vec![
                point(0.0, 0.0, 0.0, 0.0),
                point(0.5, 50.0, 0.5, 0.0),
                point(1.0, total_time_seconds, 1.0, 0.0),
            ],
        )
        .unwrap()
    }

    fn snapshot(
        lap_number: i32,
        progress: f64,
        lap_time_seconds: f64,
        brake: f64,
        throttle: f64,
    ) -> TelemetrySnapshot {
        TelemetrySnapshot {
            throttle,
            brake,
            clutch: 0.0,
            steering: 0.0,
            rpm: 7_000.0,
            gear: Gear::Forward(4),
            speed_kph: 180.0,
            lap_distance_m: Some(progress * 5_000.0),
            track_length_m: Some(5_000.0),
            lap_time_seconds: Some(lap_time_seconds),
            lap_progress: Some(progress),
            lap_number,
            sector: 1,
            current_sector1_seconds: None,
            current_sector2_seconds: None,
            last_sector1_seconds: None,
            last_sector2_seconds: None,
            last_sector3_seconds: None,
            best_sector1_seconds: None,
            best_sector2_seconds: None,
            best_sector3_seconds: None,
            vehicle: lmu_telemetry::VehicleSystems::default(),
            wheels: lmu_telemetry::Wheels::default(),
            session: lmu_telemetry::SessionData::default(),
            session_elapsed_seconds: f64::from(lap_number) * 1_000.0 + lap_time_seconds,
            session_kind: lmu_telemetry::SessionKind::Practice,
            game_phase: lmu_telemetry::GamePhase::GreenFlag,
            in_pits: false,
            in_garage: false,
            lap_invalidated: None,
            player_slot_id: 42,
            field: std::sync::Arc::from(Vec::new()),
            lap_history: std::sync::Arc::from(Vec::new()),
            delta_seconds: None,
            predicted_lap_seconds: None,
            session_best_seconds: None,
            personal_best_seconds: None,
            reference_lap_seconds: None,
            mini_sector_index: None,
            mini_sector_delta_seconds: None,
            brake_hint_meters: None,
            throttle_hint_meters: None,
            speed_hint_kph: None,
            reference_gear: None,
            reference_steering: None,
            reference_throttle: None,
            reference_brake: None,
            reference_speed_kph: None,
            fuel_current_liters: None,
            fuel_capacity_liters: None,
            fuel_last_lap_used: None,
            fuel_average_lap_used: None,
            fuel_estimated_laps_remaining: None,
        }
    }

    fn point(progress: f64, time_seconds: f64, throttle: f64, brake: f64) -> ReferencePoint {
        ReferencePoint {
            progress,
            time_seconds,
            throttle,
            brake,
            speed_kph: 100.0 + time_seconds,
            gear: 4,
            steering: 0.0,
        }
    }
}
