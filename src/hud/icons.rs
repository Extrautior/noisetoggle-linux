//! Channel glyphs for the Modern and Minimal HUD themes, drawn with
//! anti-aliased strokes. Same drawings as NoiseToggle for Windows.
//!
//! Every glyph is authored on a 24-unit grid and scaled to the requested
//! size. Outlines use a single round-capped stroke so the same drawing reads
//! cleanly at the 18 DIP (Minimal) and 26 DIP (Modern) sizes.

use super::paint::Canvas;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelGlyph {
    Game,
    Browser,
    Music,
    Chat,
    System,
    Microphone,
    Media,
    Effects,
    Generic,
}

/// Keyword table in spec order; the first match wins.
const KEYWORDS: &[(ChannelGlyph, &[&str])] = &[
    (ChannelGlyph::Game, &["game", "games", "steam", "play"]),
    (
        ChannelGlyph::Chat,
        &["chat", "voice", "discord", "teams", "call", "party"],
    ),
    (
        ChannelGlyph::Browser,
        &["browser", "chrome", "firefox", "edge", "web", "opera"],
    ),
    (
        ChannelGlyph::Music,
        &["music", "spotify", "song", "tidal", "deezer"],
    ),
    (ChannelGlyph::Microphone, &["mic", "microphone", "input"]),
    (
        ChannelGlyph::Media,
        &["media", "video", "youtube", "stream", "movie", "netflix"],
    ),
    (
        ChannelGlyph::Effects,
        &["sfx", "effect", "alert", "notification", "sound"],
    ),
    (
        ChannelGlyph::System,
        &["system", "windows", "desktop", "pc"],
    ),
];

/// Picks a glyph from a Wave Link channel name (case-insensitive keywords).
pub fn glyph_for(channel: &str) -> ChannelGlyph {
    let lowered = channel.to_lowercase();
    for (glyph, keywords) in KEYWORDS {
        if keywords.iter().any(|keyword| lowered.contains(keyword)) {
            return *glyph;
        }
    }
    ChannelGlyph::Generic
}

/// Draws `glyph` centred in the square `(x, y, size, size)` with a
/// `stroke`-pixel outline in `argb`.
pub fn draw(
    canvas: &mut Canvas,
    glyph: ChannelGlyph,
    x: f32,
    y: f32,
    size: f32,
    stroke: f32,
    argb: u32,
) {
    if size <= 0.0 || stroke <= 0.0 {
        return;
    }

    let unit = size / 24.0;
    let px = |gx: f32| x + gx * unit;
    let py = |gy: f32| y + gy * unit;
    let len = |n: f32| n * unit;

    match glyph {
        ChannelGlyph::Game => {
            // Controller body with a d-pad on the left and two buttons right.
            canvas.stroke_rounded_with(
                argb,
                px(2.5),
                py(7.0),
                len(19.0),
                len(10.0),
                len(4.5),
                stroke,
            );
            canvas.stroke_line(argb, px(6.5), py(12.0), px(10.5), py(12.0), stroke);
            canvas.stroke_line(argb, px(8.5), py(10.0), px(8.5), py(14.0), stroke);
            canvas.fill_ellipse(argb, px(16.1), py(9.4), len(2.2), len(2.2));
            canvas.fill_ellipse(argb, px(16.1), py(12.4), len(2.2), len(2.2));
        }
        ChannelGlyph::Chat => {
            // Speech bubble with a tail at the bottom left.
            canvas.stroke_rounded_with(
                argb,
                px(3.0),
                py(3.5),
                len(18.0),
                len(12.5),
                len(4.0),
                stroke,
            );
            canvas.stroke_polyline(
                argb,
                &[
                    (px(6.5), py(16.0)),
                    (px(6.5), py(20.0)),
                    (px(10.5), py(16.0)),
                ],
                stroke,
            );
        }
        ChannelGlyph::Browser => {
            // Globe: outline, equator, meridian.
            canvas.stroke_ellipse(argb, px(3.0), py(3.0), len(18.0), len(18.0), stroke);
            canvas.stroke_line(argb, px(3.0), py(12.0), px(21.0), py(12.0), stroke);
            canvas.stroke_ellipse(argb, px(8.0), py(3.0), len(8.0), len(18.0), stroke);
        }
        ChannelGlyph::Music => {
            // Eighth note: filled head, stem, flag.
            canvas.fill_ellipse(argb, px(7.2), py(14.6), len(6.6), len(4.8));
            canvas.stroke_line(argb, px(13.5), py(4.0), px(13.5), py(16.8), stroke);
            canvas.stroke_polyline(
                argb,
                &[
                    (px(13.5), py(4.0)),
                    (px(17.8), py(5.4)),
                    (px(16.0), py(9.2)),
                ],
                stroke,
            );
        }
        ChannelGlyph::Microphone => {
            // Capsule, stand arc, stem and base.
            canvas.stroke_rounded_with(
                argb,
                px(8.5),
                py(3.0),
                len(7.0),
                len(11.0),
                len(3.5),
                stroke,
            );
            canvas.stroke_arc(
                argb,
                px(5.5),
                py(7.0),
                len(13.0),
                len(12.0),
                0.0,
                180.0,
                stroke,
            );
            canvas.stroke_line(argb, px(12.0), py(19.0), px(12.0), py(21.5), stroke);
            canvas.stroke_line(argb, px(8.5), py(21.5), px(15.5), py(21.5), stroke);
        }
        ChannelGlyph::Media => {
            // Rounded screen with an outlined play triangle.
            canvas.stroke_rounded_with(
                argb,
                px(3.0),
                py(4.5),
                len(18.0),
                len(15.0),
                len(3.5),
                stroke,
            );
            canvas.stroke_polygon(
                argb,
                &[
                    (px(9.3), py(8.6)),
                    (px(15.5), py(12.0)),
                    (px(9.3), py(15.4)),
                ],
                stroke,
            );
        }
        ChannelGlyph::Effects => {
            // Bell: dome, straight sides, base line and clapper.
            canvas.stroke_arc(
                argb,
                px(5.5),
                py(4.0),
                len(13.0),
                len(13.0),
                180.0,
                180.0,
                stroke,
            );
            canvas.stroke_line(argb, px(5.5), py(10.5), px(5.5), py(15.0), stroke);
            canvas.stroke_line(argb, px(18.5), py(10.5), px(18.5), py(15.0), stroke);
            canvas.stroke_line(argb, px(4.5), py(15.5), px(19.5), py(15.5), stroke);
            canvas.fill_ellipse(argb, px(10.9), py(17.6), len(2.2), len(2.2));
        }
        ChannelGlyph::System => {
            // Monitor with a stand.
            canvas.stroke_rounded_with(
                argb,
                px(3.0),
                py(4.0),
                len(18.0),
                len(12.0),
                len(2.5),
                stroke,
            );
            canvas.stroke_line(argb, px(12.0), py(16.0), px(12.0), py(19.5), stroke);
            canvas.stroke_line(argb, px(7.5), py(20.5), px(16.5), py(20.5), stroke);
        }
        ChannelGlyph::Generic => {
            // Speaker cone with two sound waves.
            canvas.stroke_polygon(
                argb,
                &[
                    (px(2.8), py(9.2)),
                    (px(6.6), py(9.2)),
                    (px(10.6), py(5.2)),
                    (px(10.6), py(18.8)),
                    (px(6.6), py(14.8)),
                    (px(2.8), py(14.8)),
                ],
                stroke,
            );
            canvas.stroke_arc(
                argb,
                px(11.5),
                py(8.0),
                len(6.0),
                len(8.0),
                -50.0,
                100.0,
                stroke,
            );
            canvas.stroke_arc(
                argb,
                px(13.0),
                py(5.5),
                len(8.0),
                len(13.0),
                -50.0,
                100.0,
                stroke,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_mapping_follows_spec_order() {
        assert_eq!(glyph_for("Games"), ChannelGlyph::Game);
        assert_eq!(glyph_for("Steam"), ChannelGlyph::Game);
        assert_eq!(glyph_for("Music"), ChannelGlyph::Music);
        assert_eq!(glyph_for("Discord Voice Chat"), ChannelGlyph::Chat);
        assert_eq!(glyph_for("Microsoft Edge"), ChannelGlyph::Browser);
        assert_eq!(glyph_for("Microphone"), ChannelGlyph::Microphone);
        assert_eq!(glyph_for("YouTube Music"), ChannelGlyph::Music);
        assert_eq!(glyph_for("Desktop"), ChannelGlyph::System);
        assert_eq!(glyph_for("SFX"), ChannelGlyph::Effects);
        assert_eq!(glyph_for("Notification Sound"), ChannelGlyph::Effects);
    }

    #[test]
    fn game_keyword_wins_over_later_keywords() {
        // "Video Game" has both a Game and a Media keyword; Game is listed first.
        assert_eq!(glyph_for("Video Game"), ChannelGlyph::Game);
        // "Party" (Chat) beats no other; "Game Party Audio" is a Game.
        assert_eq!(glyph_for("Game Party Audio"), ChannelGlyph::Game);
    }

    #[test]
    fn unknown_names_fall_back_to_generic() {
        assert_eq!(glyph_for("Wave Link"), ChannelGlyph::Generic);
        assert_eq!(glyph_for(""), ChannelGlyph::Generic);
        assert_eq!(glyph_for("Aux 1"), ChannelGlyph::Generic);
    }

    #[test]
    fn mapping_is_case_insensitive() {
        assert_eq!(glyph_for("CHAT"), ChannelGlyph::Chat);
        assert_eq!(glyph_for("SpOtIfY"), ChannelGlyph::Music);
    }
}
