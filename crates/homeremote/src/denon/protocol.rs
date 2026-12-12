//! Encoding and decoding the Denon control protocol.
//!
//! Pure string handling, kept separate from the socket so the fiddly parts —
//! the half-step volume scale especially — are testable without a receiver.
//!
//! Commands are terminated with a bare `\r`, never `\n`.

use std::time::Duration;

use crate::device::{
    Command, DeviceState, FOLLOWS_MAIN, NavKey, Output, PowerState, TransportKey, VolumeCmd,
};
use crate::{Error, Result};

/// Command terminator.
pub const TERMINATOR: char = '\r';

/// Full-scale volume in the receiver's own units.
///
/// The AVR-S720W does not report `MVMAX` when asked, so this is the documented
/// protocol ceiling, used until the receiver volunteers otherwise.
pub const DEFAULT_MAX_VOLUME: f32 = 98.0;

/// The receiver was observed stepping by 0.5, not 1.0, in response to `MVUP`.
pub const VOLUME_STEP: f32 = 0.5;

/// A line received from the receiver.
///
/// Arrives both as a reply to a query and unsolicited, whenever anything
/// changes the receiver's state — including the physical remote. That is what
/// keeps the UI's volume honest.
#[derive(Debug, Clone, PartialEq)]
pub enum Response {
    /// Volume in receiver units (0..=max), not normalised.
    Volume(f32),
    /// The receiver announcing its own ceiling.
    MaxVolume(f32),
    Muted(bool),
    /// `PW`: the whole receiver. `ON` says nothing about which zones are on;
    /// `STANDBY` means all of them are off.
    SystemPower(bool),
    /// `ZM`: the main zone.
    Power(bool),
    Input(String),
    Zone2Power(bool),
    /// Receiver units, like [`Response::Volume`].
    Zone2Volume(f32),
    Zone2Muted(bool),
    /// A source code, or `SOURCE` when zone 2 follows the main zone.
    Zone2Input(String),
    /// A source's label, from `SSFUN ?`. Labels are user-editable on the
    /// receiver, so this is the name that actually appears on its display.
    InputName { code: String, label: String },
    /// Whether a source is enabled, from `SSSOD ?`. Disabled sources are hidden
    /// on the receiver and should be hidden in the remote too.
    InputEnabled { code: String, enabled: bool },
    /// Understood but not acted on, e.g. `SVOFF`.
    Other(String),
}

/// Parse one line from the receiver.
///
/// Returns `None` for empty lines.
pub fn parse_response(line: &str) -> Option<Response> {
    let line = line.trim_matches(|c| c == '\r' || c == '\n' || c == ' ');
    if line.is_empty() {
        return None;
    }

    // `MVMAX 98` must be tested before `MV`, or the ceiling is mistaken for the
    // current volume and the UI jumps to full scale.
    if let Some(rest) = line.strip_prefix("MVMAX") {
        return parse_volume_units(rest.trim()).map(Response::MaxVolume);
    }
    if let Some(rest) = line.strip_prefix("MV") {
        return Some(
            parse_volume_units(rest).map_or_else(|| Response::Other(line.to_string()), Response::Volume),
        );
    }
    if let Some(rest) = line.strip_prefix("MU") {
        return match rest {
            "ON" => Some(Response::Muted(true)),
            "OFF" => Some(Response::Muted(false)),
            _ => Some(Response::Other(line.to_string())),
        };
    }
    // `PW` is the whole receiver; `ZM` is the main zone alone. With zone 2
    // playing in the kitchen the receiver is `PWON` while the living room is
    // `ZMOFF`, so the two must not be read as one.
    if let Some(rest) = line.strip_prefix("PW") {
        return match rest {
            "ON" => Some(Response::SystemPower(true)),
            "STANDBY" => Some(Response::SystemPower(false)),
            _ => Some(Response::Other(line.to_string())),
        };
    }
    if let Some(rest) = line.strip_prefix("ZM") {
        return match rest {
            "ON" => Some(Response::Power(true)),
            "OFF" => Some(Response::Power(false)),
            _ => Some(Response::Other(line.to_string())),
        };
    }
    if let Some(rest) = line.strip_prefix("Z2") {
        return Some(parse_zone2(rest).unwrap_or_else(|| Response::Other(line.to_string())));
    }
    // Source setup replies. These must be tested before the bare `SI` prefix
    // below, though they don't actually collide, and before falling through.
    if let Some(rest) = line.strip_prefix("SSFUN") {
        return Some(parse_source_setup(rest).map_or_else(
            || Response::Other(line.to_string()),
            |(code, label)| Response::InputName { code, label },
        ));
    }
    if let Some(rest) = line.strip_prefix("SSSOD") {
        return Some(parse_source_setup(rest).map_or_else(
            || Response::Other(line.to_string()),
            |(code, status)| Response::InputEnabled {
                code,
                enabled: status.eq_ignore_ascii_case("USE"),
            },
        ));
    }
    // `SV` is video-select, which shares the `S` prefix but is not an input.
    if let Some(rest) = line.strip_prefix("SI") {
        return Some(Response::Input(rest.to_string()));
    }
    Some(Response::Other(line.to_string()))
}

/// Parse what follows `Z2`.
///
/// The prefix carries much more than power, volume and source: tone
/// (`Z2PSBAS 50`), channel levels (`Z2CVFL 50`), sleep (`Z2SLPOFF`). Sources are
/// matched against a known list, so none of those is read as a source.
fn parse_zone2(rest: &str) -> Option<Response> {
    match rest {
        "ON" => Some(Response::Zone2Power(true)),
        "OFF" => Some(Response::Zone2Power(false)),
        "MUON" => Some(Response::Zone2Muted(true)),
        "MUOFF" => Some(Response::Zone2Muted(false)),
        _ if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) => {
            parse_volume_units(rest).map(Response::Zone2Volume)
        }
        _ if rest == FOLLOWS_MAIN || SOURCE_CODES.contains(&rest) => {
            Some(Response::Zone2Input(rest.to_string()))
        }
        _ => None,
    }
}

/// Every source code the protocol defines, across models.
const SOURCE_CODES: &[&str] = &[
    "PHONO", "CD", "TUNER", "DVD", "BD", "TV", "SAT/CBL", "SAT", "MPLAY", "GAME",
    "HDRADIO", "NET", "PANDORA", "SIRIUSXM", "SPOTIFY", "LASTFM", "FLICKR", "IRADIO",
    "SERVER", "FAVORITES", "AUX", "AUX1", "AUX2", "AUX3", "AUX4", "AUX5", "AUX6",
    "AUX7", "BT", "USB/IPOD", "USB", "IPOD", "IPD", "IRP", "FVP", "DOCK", "VCR",
    "V.AUX", "CDR", "MD", "TAPE", "HEOS", "8K",
];

/// Split a source-setup payload into its code and value.
///
/// The code runs up to the first space and may itself contain a slash, as in
/// `SAT/CBL CBL/SAT` — code `SAT/CBL`, label `CBL/SAT`. Splitting anywhere but
/// the first space gets those wrong.
fn parse_source_setup(rest: &str) -> Option<(String, String)> {
    let (code, value) = rest.split_once(' ')?;
    let (code, value) = (code.trim(), value.trim());
    // `SSFUN END` terminates the listing rather than describing a source.
    if code.is_empty() || value.is_empty() || code.eq_ignore_ascii_case("END") {
        return None;
    }
    Some((code.to_string(), value.to_string()))
}

/// Parse the digits after `MV` into receiver units.
///
/// Two digits are whole units (`57` -> 57.0); three add a tenths digit
/// (`575` -> 57.5, `005` -> 0.5).
fn parse_volume_units(digits: &str) -> Option<f32> {
    if !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    match digits.len() {
        2 => digits.parse::<f32>().ok(),
        3 => {
            let whole: f32 = digits[..2].parse().ok()?;
            let tenths: f32 = digits[2..].parse().ok()?;
            Some(whole + tenths / 10.0)
        }
        _ => None,
    }
}

/// Format receiver units as the protocol's digits.
///
/// Rounds to the nearest half step, which is the finest the receiver accepts.
pub fn format_volume_units(units: f32, max: f32) -> String {
    let clamped = units.clamp(0.0, max);
    let stepped = (clamped / VOLUME_STEP).round() * VOLUME_STEP;
    let whole = stepped.trunc() as u32;
    if (stepped - stepped.trunc()).abs() < 0.01 {
        format!("{whole:02}")
    } else {
        format!("{whole:02}5")
    }
}

/// Format zone 2 volume. Zone 2 takes whole steps only: two digits, never
/// the main zone's three-digit half steps.
fn format_zone2_volume_units(units: f32, max: f32) -> String {
    format!("{:02}", units.clamp(0.0, max).round() as u32)
}

/// Map a normalised 0.0–1.0 level onto receiver units.
pub fn units_from_normalised(level: f32, max: f32) -> f32 {
    level.clamp(0.0, 1.0) * max
}

/// Map receiver units back onto 0.0–1.0.
pub fn normalised_from_units(units: f32, max: f32) -> f32 {
    if max <= 0.0 {
        return 0.0;
    }
    (units / max).clamp(0.0, 1.0)
}

/// Turn a [`Command`] into the protocol strings that carry it out.
///
/// Some commands need more than one line, so this returns a list.
pub fn encode(command: &Command, max_volume: f32) -> Result<Vec<String>> {
    let one = |s: String| Ok(vec![s]);
    match command {
        // `ZMON` and not `PWON`: the living room alone, so a remote that powers
        // on for a film does not also start the kitchen.
        Command::Power(PowerState::On) => one("ZMON".into()),
        // Everything off, the kitchen included.
        Command::Power(PowerState::Off) => one("PWSTANDBY".into()),
        // The receiver has no toggle; the caller resolves it against known state.
        Command::Power(PowerState::Toggle) => Err(Error::Unsupported(
            "the receiver has no power toggle; send an explicit on or off",
        )),

        Command::Volume(VolumeCmd::Up) => one("MVUP".into()),
        Command::Volume(VolumeCmd::Down) => one("MVDOWN".into()),
        Command::Volume(VolumeCmd::Set(level)) => {
            let units = units_from_normalised(*level, max_volume);
            one(format!("MV{}", format_volume_units(units, max_volume)))
        }
        Command::Volume(VolumeCmd::Mute(true)) => one("MUON".into()),
        Command::Volume(VolumeCmd::Mute(false)) => one("MUOFF".into()),
        Command::Volume(VolumeCmd::ToggleMute) => Err(Error::Unsupported(
            "the receiver has no mute toggle; send an explicit mute or unmute",
        )),

        Command::Input(name) => {
            let name = name.trim().to_ascii_uppercase();
            if name.is_empty() {
                return Err(Error::Unsupported("input name cannot be empty"));
            }
            one(format!("SI{name}"))
        }

        Command::Nav(_) | Command::Transport(_) => Err(Error::Unsupported(
            "the receiver does not handle navigation or transport keys",
        )),
        Command::Text(_) => Err(Error::Unsupported("the receiver has no text input")),
        Command::Output(_) => Err(Error::Unsupported(
            "switching outputs depends on which zones are on; plan it against state",
        )),

        Command::Raw(raw) => {
            let raw = raw.trim();
            if raw.is_empty() {
                return Err(Error::Unsupported("raw command cannot be empty"));
            }
            one(raw.to_string())
        }
    }
}

/// The queries that establish full state on connect.
///
/// `SSFUN ?` and `SSSOD ?` enumerate the sources: which exist, what the owner
/// has renamed them to, and which are enabled. Without them the remote would
/// have to hard-code a guess at the input list.
///
/// `Z2?` answers with zone 2's power, source and volume; its mute needs asking
/// separately.
pub const STATE_QUERIES: [&str; 9] = [
    "PW?", "ZM?", "MV?", "MU?", "SI?", "Z2?", "Z2MU?", "SSFUN ?", "SSSOD ?",
];

/// Wait after waking the receiver from standby, before it takes more
/// commands. The same allowance the activities give it.
pub const WAKE_DELAY: Duration = Duration::from_millis(2500);

/// Wait after turning a zone on while the receiver is already awake, before
/// setting that zone's source.
pub const ZONE_ON_DELAY: Duration = Duration::from_millis(1000);

/// One thing to do on the wire.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Send(String),
    Wait(Duration),
}

fn send(line: impl Into<String>) -> Step {
    Step::Send(line.into())
}

/// Which zone a command lands on.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Zone {
    Main,
    Zone2,
}

/// The zones that are playing what the remote is controlling.
///
/// Zone 2 joins in only when it follows the main zone. Playing its own source
/// in the kitchen, it is someone else's music and the living room's volume
/// buttons leave it alone.
fn active_zones(state: &DeviceState) -> &'static [Zone] {
    match state.output() {
        Some(Output::Zone2) => &[Zone::Zone2],
        Some(Output::Both) => &[Zone::Main, Zone::Zone2],
        _ => &[Zone::Main],
    }
}

/// Turn a command into steps, against what is known of the receiver.
///
/// Volume and input go to whichever zones are playing; switching outputs
/// depends on which zones are on now. Everything else is the same in any state.
pub fn plan(command: &Command, state: &DeviceState, max_volume: f32) -> Result<Vec<Step>> {
    match command {
        Command::Output(target) => plan_output(*target, state),
        Command::Volume(volume) => {
            let mut steps = Vec::new();
            for zone in active_zones(state) {
                let line = match zone {
                    Zone::Main => {
                        encode(command, max_volume)?.into_iter().map(Step::Send).collect()
                    }
                    Zone::Zone2 => vec![send(encode_zone2_volume(volume, max_volume)?)],
                };
                steps.extend(line);
            }
            Ok(steps)
        }
        // In zone 2 alone, the input is the kitchen's. With both playing, the
        // main zone's input carries zone 2 along, as it follows.
        Command::Input(name) if state.output() == Some(Output::Zone2) => {
            let name = name.trim().to_ascii_uppercase();
            if name.is_empty() {
                return Err(Error::Unsupported("input name cannot be empty"));
            }
            Ok(vec![send(format!("Z2{name}"))])
        }
        other => Ok(encode(other, max_volume)?.into_iter().map(Step::Send).collect()),
    }
}

fn encode_zone2_volume(volume: &VolumeCmd, max_volume: f32) -> Result<String> {
    Ok(match volume {
        VolumeCmd::Up => "Z2UP".into(),
        VolumeCmd::Down => "Z2DOWN".into(),
        VolumeCmd::Set(level) => {
            let units = units_from_normalised(*level, max_volume);
            format!("Z2{}", format_zone2_volume_units(units, max_volume))
        }
        VolumeCmd::Mute(true) => "Z2MUON".into(),
        VolumeCmd::Mute(false) => "Z2MUOFF".into(),
        VolumeCmd::ToggleMute => {
            return Err(Error::Unsupported(
                "the receiver has no mute toggle; send an explicit mute or unmute",
            ));
        }
    })
}

/// The steps from the zones that are on now to `target`.
///
/// What is playing carries over: moving from the kitchen to the living room
/// brings the kitchen's source with it, and the other way round. The zone
/// being joined is turned on before the other is turned off, so the music
/// hands over rather than stopping between rooms.
fn plan_output(target: Output, state: &DeviceState) -> Result<Vec<Step>> {
    let Some(zone2) = state.zone2.as_ref() else {
        return Err(Error::Unsupported(
            "the receiver has not reported a second zone",
        ));
    };
    let (Some(main_on), Some(zone2_on)) = (state.power, zone2.power) else {
        return Err(Error::Unsupported(
            "cannot switch outputs: the receiver's state is not known yet",
        ));
    };
    let follows = zone2.follows_main();
    let main_source = state.input.as_deref();
    // Zone 2's own source. Following the main zone, it has none.
    let zone2_source = zone2.input.as_deref().filter(|_| !follows);

    let mut steps = Vec::new();
    match target {
        Output::Main => {
            if !main_on {
                steps.push(send("ZMON"));
                if zone2_on {
                    steps.push(Step::Wait(ZONE_ON_DELAY));
                    if let Some(source) = zone2_source {
                        steps.push(send(format!("SI{source}")));
                    }
                }
            }
            if zone2_on {
                steps.push(send("Z2OFF"));
            }
        }
        Output::Zone2 => {
            if !zone2_on {
                steps.push(send("Z2ON"));
                if main_on {
                    steps.push(Step::Wait(ZONE_ON_DELAY));
                    if let Some(source) = main_source {
                        steps.push(send(format!("Z2{source}")));
                    }
                }
            } else if main_on && follows {
                // Pin zone 2 to what it is playing before the main zone, which
                // it follows, turns off.
                if let Some(source) = main_source {
                    steps.push(send(format!("Z2{source}")));
                }
            }
            if main_on {
                steps.push(send("ZMOFF"));
            }
        }
        Output::Both => match (main_on, zone2_on) {
            (true, true) => {
                if !follows {
                    steps.push(send(format!("Z2{FOLLOWS_MAIN}")));
                }
            }
            (true, false) => {
                steps.push(send("Z2ON"));
                steps.push(Step::Wait(ZONE_ON_DELAY));
                steps.push(send(format!("Z2{FOLLOWS_MAIN}")));
            }
            (false, true) => {
                steps.push(send("ZMON"));
                steps.push(Step::Wait(ZONE_ON_DELAY));
                if let Some(source) = zone2_source {
                    steps.push(send(format!("SI{source}")));
                }
                steps.push(send(format!("Z2{FOLLOWS_MAIN}")));
            }
            (false, false) => {
                steps.push(send("ZMON"));
                steps.push(Step::Wait(WAKE_DELAY));
                steps.push(send("Z2ON"));
                steps.push(Step::Wait(ZONE_ON_DELAY));
                steps.push(send(format!("Z2{FOLLOWS_MAIN}")));
            }
        },
    }
    Ok(steps)
}

/// Friendly names for sources that `SSFUN ?` does not describe — the network
/// and tuner sources, which cannot be renamed on the receiver.
pub fn default_input_label(code: &str) -> &str {
    match code {
        "TUNER" => "Tuner",
        "BT" => "Bluetooth",
        "NET" => "HEOS Music",
        "USB/IPOD" => "USB / iPod",
        "USB" => "USB",
        "IPOD" => "iPod",
        "FAVORITES" => "Favourites",
        "IRADIO" => "Internet Radio",
        "SERVER" => "Media Server",
        "PANDORA" => "Pandora",
        "SIRIUSXM" => "SiriusXM",
        "SPOTIFY" => "Spotify",
        "PHONO" => "Phono",
        "CD" => "CD",
        other => other,
    }
}

/// Ignored by the [`Command::Nav`] arm above, listed so an exhaustive match on
/// the shared vocabulary stays honest if new keys are added.
#[allow(dead_code)]
fn _unsupported_keys(_: NavKey, _: TransportKey) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_whole_and_half_step_volumes() {
        // Both observed live: MVUP moved the receiver from MV57 to MV575.
        assert_eq!(parse_response("MV57"), Some(Response::Volume(57.0)));
        assert_eq!(parse_response("MV575"), Some(Response::Volume(57.5)));
        assert_eq!(parse_response("MV05"), Some(Response::Volume(5.0)));
        assert_eq!(parse_response("MV005"), Some(Response::Volume(0.5)));
        assert_eq!(parse_response("MV00"), Some(Response::Volume(0.0)));
    }

    #[test]
    fn max_volume_is_not_mistaken_for_current_volume() {
        // `MVMAX 98` shares the MV prefix. Reading it as a level would slam the
        // UI to full scale.
        assert_eq!(parse_response("MVMAX 98"), Some(Response::MaxVolume(98.0)));
        assert_eq!(parse_response("MVMAX 985"), Some(Response::MaxVolume(98.5)));
    }

    #[test]
    fn system_power_is_kept_apart_from_the_main_zone() {
        assert_eq!(parse_response("PWON"), Some(Response::SystemPower(true)));
        assert_eq!(parse_response("PWSTANDBY"), Some(Response::SystemPower(false)));
        assert_eq!(parse_response("ZMON"), Some(Response::Power(true)));
        assert_eq!(parse_response("ZMOFF"), Some(Response::Power(false)));
    }

    #[test]
    fn parses_mute_and_input() {
        assert_eq!(parse_response("MUON"), Some(Response::Muted(true)));
        assert_eq!(parse_response("MUOFF"), Some(Response::Muted(false)));
        assert_eq!(parse_response("SIBD"), Some(Response::Input("BD".into())));
        assert_eq!(parse_response("SIMPLAY"), Some(Response::Input("MPLAY".into())));
    }

    #[test]
    fn parses_renamed_source_labels() {
        // Captured from the AVR-S720W: this unit has MPLAY renamed "Cameras".
        assert_eq!(
            parse_response("SSFUNMPLAY Cameras     "),
            Some(Response::InputName {
                code: "MPLAY".into(),
                label: "Cameras".into()
            })
        );
        assert_eq!(
            parse_response("SSFUNBD Blu-ray     "),
            Some(Response::InputName {
                code: "BD".into(),
                label: "Blu-ray".into()
            })
        );
    }

    #[test]
    fn a_source_code_may_contain_a_slash() {
        // `SSFUNSAT/CBL CBL/SAT` splits at the FIRST space, not the slash.
        assert_eq!(
            parse_response("SSFUNSAT/CBL CBL/SAT     "),
            Some(Response::InputName {
                code: "SAT/CBL".into(),
                label: "CBL/SAT".into()
            })
        );
        assert_eq!(
            parse_response("SSSODUSB/IPOD USE"),
            Some(Response::InputEnabled {
                code: "USB/IPOD".into(),
                enabled: true
            })
        );
    }

    #[test]
    fn parses_source_enablement() {
        assert_eq!(
            parse_response("SSSODDVD USE"),
            Some(Response::InputEnabled {
                code: "DVD".into(),
                enabled: true
            })
        );
        assert_eq!(
            parse_response("SSSODCD DEL"),
            Some(Response::InputEnabled {
                code: "CD".into(),
                enabled: false
            })
        );
    }

    #[test]
    fn source_listing_terminators_are_not_sources() {
        assert_eq!(
            parse_response("SSFUN END"),
            Some(Response::Other("SSFUN END".into()))
        );
        assert_eq!(
            parse_response("SSSOD END"),
            Some(Response::Other("SSSOD END".into()))
        );
    }

    #[test]
    fn network_sources_get_readable_default_labels() {
        // These never appear in SSFUN, so without a default the UI would show
        // raw protocol codes.
        assert_eq!(default_input_label("BT"), "Bluetooth");
        assert_eq!(default_input_label("USB/IPOD"), "USB / iPod");
        // An unknown code is shown as-is rather than hidden.
        assert_eq!(default_input_label("WEIRD"), "WEIRD");
    }

    #[test]
    fn video_select_is_not_an_input() {
        // `SI?` replies with both SIBD and SVOFF; only the first is the input.
        assert_eq!(parse_response("SVOFF"), Some(Response::Other("SVOFF".into())));
    }

    #[test]
    fn tolerates_line_endings_and_blank_lines() {
        assert_eq!(parse_response("MV57\r"), Some(Response::Volume(57.0)));
        assert_eq!(parse_response("  MV57  "), Some(Response::Volume(57.0)));
        assert_eq!(parse_response(""), None);
        assert_eq!(parse_response("\r"), None);
    }

    #[test]
    fn unknown_lines_survive_as_other() {
        // The receiver volunteers plenty we don't model; none of it may panic
        // or be silently read as a volume.
        assert_eq!(parse_response("PSBAS 50"), Some(Response::Other("PSBAS 50".into())));
        assert_eq!(parse_response("MVWEIRD"), Some(Response::Other("MVWEIRD".into())));
    }

    #[test]
    fn formats_volume_at_half_step_resolution() {
        assert_eq!(format_volume_units(57.0, 98.0), "57");
        assert_eq!(format_volume_units(57.5, 98.0), "575");
        assert_eq!(format_volume_units(5.0, 98.0), "05");
        assert_eq!(format_volume_units(0.5, 98.0), "005");
        assert_eq!(format_volume_units(0.0, 98.0), "00");
    }

    #[test]
    fn formatting_rounds_to_the_nearest_step() {
        assert_eq!(format_volume_units(57.3, 98.0), "575");
        assert_eq!(format_volume_units(57.1, 98.0), "57");
        assert_eq!(format_volume_units(57.8, 98.0), "58");
    }

    #[test]
    fn formatting_clamps_to_the_ceiling() {
        // Nothing may talk the receiver past its own maximum.
        assert_eq!(format_volume_units(200.0, 98.0), "98");
        assert_eq!(format_volume_units(-10.0, 98.0), "00");
    }

    #[test]
    fn volume_round_trips_through_the_wire_format() {
        let mut units = 0.0;
        while units <= 98.0 {
            let encoded = format_volume_units(units, 98.0);
            let decoded = parse_response(&format!("MV{encoded}")).unwrap();
            assert_eq!(
                decoded,
                Response::Volume(units),
                "{units} did not survive as {encoded}"
            );
            units += VOLUME_STEP;
        }
    }

    #[test]
    fn normalisation_maps_onto_the_full_scale() {
        assert_eq!(units_from_normalised(0.0, 98.0), 0.0);
        assert_eq!(units_from_normalised(1.0, 98.0), 98.0);
        assert_eq!(units_from_normalised(0.5, 98.0), 49.0);
        // Out-of-range input must not produce out-of-range volume.
        assert_eq!(units_from_normalised(5.0, 98.0), 98.0);
        assert_eq!(units_from_normalised(-1.0, 98.0), 0.0);
    }

    #[test]
    fn normalisation_round_trips() {
        for level in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
            let units = units_from_normalised(level, 98.0);
            assert!((normalised_from_units(units, 98.0) - level).abs() < 0.001);
        }
    }

    #[test]
    fn encodes_the_common_commands() {
        let enc = |c: Command| encode(&c, 98.0).unwrap();
        assert_eq!(enc(Command::Power(PowerState::On)), ["ZMON"]);
        assert_eq!(enc(Command::Power(PowerState::Off)), ["PWSTANDBY"]);
        assert_eq!(enc(Command::Volume(VolumeCmd::Up)), ["MVUP"]);
        assert_eq!(enc(Command::Volume(VolumeCmd::Down)), ["MVDOWN"]);
        assert_eq!(enc(Command::Volume(VolumeCmd::Mute(true))), ["MUON"]);
        assert_eq!(enc(Command::Volume(VolumeCmd::Set(0.5))), ["MV49"]);
        assert_eq!(enc(Command::Input("mplay".into())), ["SIMPLAY"]);
        assert_eq!(enc(Command::Raw("PSBAS UP".into())), ["PSBAS UP"]);
    }

    #[test]
    fn rejects_what_the_receiver_cannot_do() {
        // A toggle needs state the protocol layer doesn't have; failing loudly
        // beats guessing and turning the room off.
        assert!(encode(&Command::Power(PowerState::Toggle), 98.0).is_err());
        assert!(encode(&Command::Volume(VolumeCmd::ToggleMute), 98.0).is_err());
        assert!(encode(&Command::Nav(NavKey::Up), 98.0).is_err());
        assert!(encode(&Command::Transport(TransportKey::Play), 98.0).is_err());
        assert!(encode(&Command::Input("  ".into()), 98.0).is_err());
        assert!(encode(&Command::Raw("".into()), 98.0).is_err());
    }

    #[test]
    fn parses_zone2_state() {
        assert_eq!(parse_response("Z2ON"), Some(Response::Zone2Power(true)));
        assert_eq!(parse_response("Z2OFF"), Some(Response::Zone2Power(false)));
        assert_eq!(parse_response("Z2MUON"), Some(Response::Zone2Muted(true)));
        assert_eq!(parse_response("Z230"), Some(Response::Zone2Volume(30.0)));
        assert_eq!(parse_response("Z2NET"), Some(Response::Zone2Input("NET".into())));
        assert_eq!(
            parse_response("Z2SAT/CBL"),
            Some(Response::Zone2Input("SAT/CBL".into()))
        );
        assert_eq!(
            parse_response("Z2SOURCE"),
            Some(Response::Zone2Input("SOURCE".into()))
        );
    }

    #[test]
    fn zone2_settings_are_not_read_as_sources() {
        // All share the Z2 prefix with the source replies.
        for line in ["Z2PSBAS 50", "Z2CVFL 50", "Z2SLPOFF", "Z2CSST", "Z2HPF OFF", "Z2"] {
            assert_eq!(
                parse_response(line),
                Some(Response::Other(line.into())),
                "{line}"
            );
        }
    }

    #[test]
    fn zone2_volume_is_whole_steps() {
        assert_eq!(format_zone2_volume_units(30.4, 98.0), "30");
        assert_eq!(format_zone2_volume_units(5.0, 98.0), "05");
        assert_eq!(format_zone2_volume_units(200.0, 98.0), "98");
    }

    use crate::device::ZoneState;

    /// A receiver state: main zone power and source, zone 2 power and source.
    fn zones(main: bool, main_input: &str, zone2: bool, zone2_input: &str) -> DeviceState {
        DeviceState {
            reachable: true,
            power: Some(main),
            input: Some(main_input.into()),
            zone2: Some(ZoneState {
                power: Some(zone2),
                input: Some(zone2_input.into()),
                ..ZoneState::default()
            }),
            ..DeviceState::default()
        }
    }

    fn lines(command: Command, state: &DeviceState) -> Vec<String> {
        plan(&command, state, 98.0)
            .unwrap()
            .into_iter()
            .filter_map(|step| match step {
                Step::Send(line) => Some(line),
                Step::Wait(_) => None,
            })
            .collect()
    }

    #[test]
    fn output_is_read_from_both_zones() {
        assert_eq!(zones(true, "BD", false, "NET").output(), Some(Output::Main));
        assert_eq!(zones(false, "BD", true, "NET").output(), Some(Output::Zone2));
        assert_eq!(zones(true, "BD", true, "SOURCE").output(), Some(Output::Both));
        // Both on with their own sources is two rooms doing their own thing.
        assert_eq!(zones(true, "BD", true, "NET").output(), None);
        assert_eq!(zones(false, "BD", false, "NET").output(), None);
    }

    #[test]
    fn moving_to_the_kitchen_takes_the_living_rooms_source() {
        let state = zones(true, "BD", false, "NET");
        assert_eq!(
            lines(Command::Output(Output::Zone2), &state),
            ["Z2ON", "Z2BD", "ZMOFF"]
        );
    }

    #[test]
    fn moving_to_the_living_room_takes_the_kitchens_source() {
        let state = zones(false, "BD", true, "NET");
        assert_eq!(
            lines(Command::Output(Output::Main), &state),
            ["ZMON", "SINET", "Z2OFF"]
        );
    }

    #[test]
    fn leaving_both_pins_the_kitchen_before_the_main_zone_goes() {
        // Zone 2 follows the main zone; without pinning it, turning the main
        // zone off could leave it following nothing.
        let state = zones(true, "BD", true, "SOURCE");
        assert_eq!(
            lines(Command::Output(Output::Zone2), &state),
            ["Z2BD", "ZMOFF"]
        );
        assert_eq!(lines(Command::Output(Output::Main), &state), ["Z2OFF"]);
    }

    #[test]
    fn both_makes_zone2_follow_the_main_zone() {
        assert_eq!(
            lines(Command::Output(Output::Both), &zones(true, "BD", false, "NET")),
            ["Z2ON", "Z2SOURCE"]
        );
        assert_eq!(
            lines(Command::Output(Output::Both), &zones(false, "BD", true, "NET")),
            ["ZMON", "SINET", "Z2SOURCE"]
        );
        // Two rooms on different sources: joining the kitchen to the living room.
        assert_eq!(
            lines(Command::Output(Output::Both), &zones(true, "BD", true, "NET")),
            ["Z2SOURCE"]
        );
    }

    #[test]
    fn both_from_standby_waits_for_the_receiver_to_wake() {
        let steps = plan(
            &Command::Output(Output::Both),
            &zones(false, "BD", false, "NET"),
            98.0,
        )
        .unwrap();
        assert_eq!(
            steps,
            [
                send("ZMON"),
                Step::Wait(WAKE_DELAY),
                send("Z2ON"),
                Step::Wait(ZONE_ON_DELAY),
                send("Z2SOURCE"),
            ]
        );
    }

    #[test]
    fn a_source_is_set_only_after_its_zone_has_had_time_to_turn_on() {
        let steps = plan(
            &Command::Output(Output::Zone2),
            &zones(true, "BD", false, "NET"),
            98.0,
        )
        .unwrap();
        let on = steps.iter().position(|s| *s == send("Z2ON")).unwrap();
        let source = steps.iter().position(|s| *s == send("Z2BD")).unwrap();
        assert!(steps[on..source].iter().any(|s| matches!(s, Step::Wait(_))));
    }

    #[test]
    fn choosing_the_current_output_sends_nothing() {
        assert!(lines(Command::Output(Output::Main), &zones(true, "BD", false, "NET")).is_empty());
        assert!(lines(Command::Output(Output::Zone2), &zones(false, "BD", true, "NET")).is_empty());
        assert!(lines(Command::Output(Output::Both), &zones(true, "BD", true, "SOURCE")).is_empty());
    }

    #[test]
    fn switching_outputs_refuses_to_guess() {
        let mut state = zones(true, "BD", false, "NET");
        state.zone2.as_mut().unwrap().power = None;
        assert!(plan(&Command::Output(Output::Zone2), &state, 98.0).is_err());
        state.zone2 = None;
        assert!(plan(&Command::Output(Output::Zone2), &state, 98.0).is_err());
    }

    #[test]
    fn volume_goes_to_the_zones_playing() {
        let up = || Command::Volume(VolumeCmd::Up);
        assert_eq!(lines(up(), &zones(true, "BD", false, "NET")), ["MVUP"]);
        assert_eq!(lines(up(), &zones(false, "BD", true, "NET")), ["Z2UP"]);
        assert_eq!(lines(up(), &zones(true, "BD", true, "SOURCE")), ["MVUP", "Z2UP"]);
        // The kitchen playing its own music is not the living room's to turn up.
        assert_eq!(lines(up(), &zones(true, "BD", true, "NET")), ["MVUP"]);
        assert_eq!(
            lines(
                Command::Volume(VolumeCmd::Mute(true)),
                &zones(false, "BD", true, "NET")
            ),
            ["Z2MUON"]
        );
        assert_eq!(
            lines(
                Command::Volume(VolumeCmd::Set(0.5)),
                &zones(false, "BD", true, "NET")
            ),
            ["Z249"]
        );
    }

    #[test]
    fn input_goes_to_the_kitchen_when_only_the_kitchen_plays() {
        let input = || Command::Input("bt".into());
        assert_eq!(lines(input(), &zones(false, "BD", true, "NET")), ["Z2BT"]);
        // With both, zone 2 follows the main zone's input by itself.
        assert_eq!(lines(input(), &zones(true, "BD", true, "SOURCE")), ["SIBT"]);
        assert_eq!(lines(input(), &zones(true, "BD", false, "NET")), ["SIBT"]);
        // With everything off, the main zone, as before zones existed.
        assert_eq!(lines(input(), &zones(false, "BD", false, "NET")), ["SIBT"]);
    }
}
