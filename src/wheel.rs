//! Wheel behaviour, unchanged from NoiseToggle for Windows: turning follows the
//! focused app, pressing switches to choosing a channel by hand.

use rust_decimal::Decimal;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelAction {
    CounterClockwise,
    Clockwise,
    Press,
}

#[derive(Clone, Debug)]
pub struct WheelSettings {
    pub select_foreground_on_press: bool,
    pub hud_auto_hide_milliseconds: u64,
    pub step_percent: Decimal,
}

#[derive(Clone, Debug)]
pub struct Mix {
    pub id: u64,
    pub level: Decimal,
}

#[derive(Clone, Debug)]
pub struct Channel {
    pub id: u64,
    pub active: bool,
    pub session_channel: bool,
    pub peak: Decimal,
    pub mix: Option<Mix>,
}

#[derive(Clone, Debug)]
pub struct WheelView {
    pub foreground_process_id: u32,
    pub channels: Vec<Channel>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WheelCommand {
    Render,
    SetVolume {
        channel: u64,
        mix: u64,
        level: Decimal,
    },
}

#[derive(Debug)]
pub struct WheelState {
    adjusting: bool,
    manual_mode: bool,
    follow_foreground: bool,
    automatic_process_id: u32,
    last_wheel_action: Duration,
    selected: usize,
}

impl Default for WheelState {
    fn default() -> Self {
        Self {
            adjusting: false,
            manual_mode: false,
            follow_foreground: false,
            automatic_process_id: 0,
            last_wheel_action: Duration::ZERO,
            selected: 0,
        }
    }
}

impl WheelState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn for_foreground_follow(enabled: bool) -> Self {
        Self {
            adjusting: enabled,
            follow_foreground: enabled,
            ..Self::default()
        }
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn select(&mut self, index: usize) {
        self.selected = index;
    }

    pub fn adjusting(&self) -> bool {
        self.adjusting
    }

    fn timed_out(&self, now: Duration, settings: &WheelSettings) -> bool {
        let timeout_ms = (settings.hud_auto_hide_milliseconds + 200).max(900);
        now - self.last_wheel_action > Duration::from_millis(timeout_ms)
    }

    /// A press put the wheel in manual channel selection, and the user is
    /// still at it.
    pub fn is_manual(&self, now: Duration, settings: &WheelSettings) -> bool {
        self.manual_mode && !self.timed_out(now, settings)
    }

    /// Classic adjustment and locked manual adjustment retain the selected
    /// channel when active filtering removes it. Automatic and browse modes
    /// continue to show only the channels they select from.
    pub fn retains_inactive_selection(&self, settings: &WheelSettings) -> bool {
        self.adjusting && (!settings.select_foreground_on_press || self.manual_mode)
    }

    pub fn process(
        &mut self,
        action: WheelAction,
        now: Duration,
        settings: &WheelSettings,
        view: &WheelView,
    ) -> Vec<WheelCommand> {
        let mut commands = Vec::with_capacity(2);
        let timeout_ms = (settings.hud_auto_hide_milliseconds + 200).max(900);
        let interaction_timeout = Duration::from_millis(timeout_ms);

        if settings.select_foreground_on_press && now - self.last_wheel_action > interaction_timeout
        {
            self.follow_foreground = true;
            self.manual_mode = false;
            self.automatic_process_id = 0;
            self.adjusting = true;
        }
        self.last_wheel_action = now;

        if action == WheelAction::Press {
            self.press(settings, view, &mut commands);
        } else {
            self.turn(action, settings, view, &mut commands);
        }
        commands
    }

    fn press(
        &mut self,
        settings: &WheelSettings,
        view: &WheelView,
        commands: &mut Vec<WheelCommand>,
    ) {
        // Upstream only required a non-empty channel list here, not a channel
        // that is currently producing audio. Pressing while everything is
        // silent must still enter browse mode (or toggle a retained inactive
        // selection), otherwise the wheel appears dead when no app is playing.
        if view.channels.is_empty() {
            return;
        }

        if settings.select_foreground_on_press {
            if !self.manual_mode {
                self.manual_mode = true;
                self.follow_foreground = false;
                self.adjusting = false;
            } else {
                self.adjusting = !self.adjusting;
            }
        } else {
            self.adjusting = !self.adjusting;
        }
        commands.push(WheelCommand::Render);
    }

    fn turn(
        &mut self,
        action: WheelAction,
        settings: &WheelSettings,
        view: &WheelView,
        commands: &mut Vec<WheelCommand>,
    ) {
        let direction: i64 = if action == WheelAction::Clockwise {
            1
        } else {
            -1
        };

        if settings.select_foreground_on_press && !self.manual_mode {
            let foreground_process_id = view.foreground_process_id;
            let selected_active = view
                .channels
                .get(self.selected)
                .map(|channel| channel.active)
                .unwrap_or(false);

            if self.follow_foreground
                || foreground_process_id != self.automatic_process_id
                || view.channels.is_empty()
                || !selected_active
            {
                self.select_foreground_channel(view);
            }

            // Keep this channel stable for the rest of the interaction. After
            // inactivity, or a real focus change, the next turn resolves again.
            self.follow_foreground = false;
            self.automatic_process_id = foreground_process_id;
            self.adjusting = true;
        }

        if !self.adjusting {
            if view.channels.is_empty() {
                return;
            }
            let count = view.channels.len() as i64;
            self.selected = ((self.selected as i64 + direction).rem_euclid(count)) as usize;
            commands.push(WheelCommand::Render);
            return;
        }

        let Some(channel) = view.channels.get(self.selected) else {
            return;
        };
        if settings.select_foreground_on_press && !self.manual_mode && !channel.active {
            return;
        }
        let Some(mix) = &channel.mix else {
            return;
        };

        let step = settings.step_percent / Decimal::from(100);
        let next = clamp_level(mix.level + Decimal::from(direction) * step);
        commands.push(WheelCommand::Render);
        commands.push(WheelCommand::SetVolume {
            channel: channel.id,
            mix: mix.id,
            level: next,
        });
    }

    fn select_foreground_channel(&mut self, view: &WheelView) {
        let active_count = view
            .channels
            .iter()
            .filter(|channel| channel.active)
            .count();
        if active_count == 0 {
            return;
        }

        let use_session_channels = active_count > 1 && view.foreground_process_id != 0;
        let mut best: Option<(usize, bool, Decimal)> = None;

        for (index, channel) in view.channels.iter().enumerate() {
            if !channel.active {
                continue;
            }
            let session = use_session_channels && channel.session_channel;
            best = match best {
                None => Some((index, session, channel.peak)),
                Some((best_index, best_session, best_peak)) => {
                    let better = (!best_session && session)
                        || (best_session == session && channel.peak > best_peak);
                    if better {
                        Some((index, session, channel.peak))
                    } else {
                        Some((best_index, best_session, best_peak))
                    }
                }
            };
        }

        if let Some((index, _, _)) = best {
            self.selected = index;
        }
    }
}

fn clamp_level(value: Decimal) -> Decimal {
    if value < Decimal::ZERO {
        Decimal::ZERO
    } else if value > Decimal::ONE {
        Decimal::ONE
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(select_foreground_on_press: bool) -> WheelSettings {
        WheelSettings {
            select_foreground_on_press,
            hud_auto_hide_milliseconds: 1_800,
            step_percent: Decimal::from(5),
        }
    }

    fn one_active_channel() -> WheelView {
        WheelView {
            foreground_process_id: 1,
            channels: vec![Channel {
                id: 0,
                active: true,
                session_channel: false,
                peak: Decimal::ZERO,
                mix: Some(Mix {
                    id: 1,
                    level: Decimal::new(5, 1),
                }),
            }],
        }
    }

    #[test]
    fn inactive_retention_is_limited_to_classic_or_locked_manual_adjustment() {
        let view = one_active_channel();
        let classic = settings(false);
        let mut classic_state = WheelState::default();
        assert!(!classic_state.retains_inactive_selection(&classic));
        classic_state.process(WheelAction::Press, Duration::ZERO, &classic, &view);
        assert!(classic_state.adjusting());
        assert!(classic_state.retains_inactive_selection(&classic));

        let foreground = settings(true);
        let mut manual_state = WheelState::for_foreground_follow(true);
        assert!(!manual_state.retains_inactive_selection(&foreground));
        manual_state.process(WheelAction::Press, Duration::ZERO, &foreground, &view);
        assert!(!manual_state.adjusting());
        assert!(!manual_state.retains_inactive_selection(&foreground));
        manual_state.process(
            WheelAction::Press,
            Duration::from_millis(100),
            &foreground,
            &view,
        );
        assert!(manual_state.adjusting());
        assert!(manual_state.retains_inactive_selection(&foreground));
    }

    #[test]
    fn press_with_silent_channels_still_enters_browse_and_toggles() {
        // Channels are listed but none is producing audio. Upstream still
        // treats the press as meaningful (it enters browse / locks the manual
        // selection), so the wheel must not be a no-op while everything is
        // silent.
        let silent = WheelView {
            foreground_process_id: 7,
            channels: vec![Channel {
                id: 0,
                active: false,
                session_channel: false,
                peak: Decimal::ZERO,
                mix: Some(Mix {
                    id: 1,
                    level: Decimal::new(5, 1),
                }),
            }],
        };

        let foreground = settings(true);
        let mut state = WheelState::for_foreground_follow(true);
        state.process(WheelAction::Press, Duration::ZERO, &foreground, &silent);
        assert!(
            !state.adjusting(),
            "first press must enter browse (manual) mode even with no audio"
        );
        state.process(
            WheelAction::Press,
            Duration::from_millis(100),
            &foreground,
            &silent,
        );
        assert!(
            state.adjusting(),
            "second press must lock the manual channel"
        );

        // Classic mode toggles adjustment on any non-empty channel list too.
        let classic = settings(false);
        let mut classic_state = WheelState::default();
        classic_state.process(WheelAction::Press, Duration::ZERO, &classic, &silent);
        assert!(classic_state.adjusting());
    }
}
