//! Draws the interface from its state.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Margin, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Wrap};
use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

use crate::app::{App, Notice, Screen};

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const ACCENT: Color = Color::Cyan;
/// Shown while signing in, before anything has been sent: whoever binds dictation to a key
/// should have read where the audio goes.
const WHERE_AUDIO_GOES: [&str; 2] = [
    "Audio from the microphone and from the files you choose is sent to Telegram for recognition.",
    "Telegram offers transcription to Premium subscribers.",
];

const STEPS: [&str; 5] = [
    "API ID",
    "API hash",
    "Phone number",
    "Login code",
    "Password, if two-step verification is on",
];

const CREDENTIALS_HELP: &str = "From https://my.telegram.org, under API development tools.";

fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

struct Field {
    label: &'static str,
    help: String,
    masked: bool,
}

fn field(screen: &Screen) -> Option<Field> {
    let (label, help, masked) = match screen {
        Screen::Connecting => return None,
        Screen::ApiId => ("API ID", CREDENTIALS_HELP.to_string(), false),
        Screen::ApiHash => ("API hash", CREDENTIALS_HELP.to_string(), true),
        Screen::Phone => (
            "Phone number",
            "International format with the country code, for example 14155550123.".to_string(),
            false,
        ),
        Screen::Code => (
            "Login code",
            "Telegram sent it to your other devices, or by SMS.".to_string(),
            false,
        ),
        Screen::Password { hint } => (
            "Two-step verification password",
            match hint {
                Some(hint) => format!("Hint: {hint}"),
                None => "The password you set in Telegram's settings.".to_string(),
            },
            true,
        ),
        Screen::Ready => (
            "Audio file",
            "Ogg/Opus, at most 1 MiB and 30 minutes. A path can be pasted.".to_string(),
            false,
        ),
    };
    Some(Field {
        label,
        help,
        masked,
    })
}

/// Draws one frame and returns how far down the transcript can scroll.
pub fn draw(frame: &mut Frame, app: &App) -> u16 {
    let area = frame.area().inner(Margin::new(1, 0));
    let [header, _, label, input, help, _, body, status, keys] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(3),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);

    draw_header(frame, header, app);
    if let Some(field) = field(&app.screen) {
        frame.render_widget(Line::from(field.label).style(dim()), label);
        draw_input(frame, input, app, field.masked);
        frame.render_widget(Line::from(field.help).style(dim()), help);
    }
    let max_scroll = match app.screen {
        Screen::Connecting => 0,
        Screen::Ready => draw_transcript(frame, body, app),
        _ => {
            draw_steps(frame, body, &app.screen);
            0
        }
    };
    frame.render_widget(status_line(app), status);
    frame.render_widget(Line::from(keys_for(&app.screen)).style(dim()), keys);
    max_scroll
}

fn draw_header(frame: &mut Frame, area: Rect, app: &App) {
    let title = Line::from(vec![
        Span::styled("tstt", Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)),
        Span::styled("  Telegram speech-to-text", dim()),
    ]);
    let account = match app.screen {
        Screen::Connecting => "connecting",
        Screen::Ready => "signed in",
        _ => "signed out",
    };
    frame.render_widget(title, area);
    frame.render_widget(Line::from(account).style(dim()).right_aligned(), area);
}

fn draw_input(frame: &mut Frame, area: Rect, app: &App, masked: bool) {
    let active = app.busy.is_none();
    let border = if active {
        Style::new().fg(ACCENT)
    } else {
        dim()
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(border);
    let inner = block.inner(area).inner(Margin::new(1, 0));
    frame.render_widget(block, area);

    let shown = if masked {
        "•".repeat(app.input.chars().count())
    } else {
        app.input.clone()
    };
    // One column stays free for the cursor.
    let visible = tail(&shown, usize::from(inner.width.saturating_sub(1)));
    frame.render_widget(Line::from(visible), inner);
    if active && inner.width > 0 && inner.height > 0 {
        let column = u16::try_from(visible.width()).unwrap_or(u16::MAX);
        frame.set_cursor_position(Position::new(inner.x.saturating_add(column), inner.y));
    }
}

fn draw_steps(frame: &mut Frame, area: Rect, screen: &Screen) {
    let current = match screen {
        Screen::ApiId => 0,
        Screen::ApiHash => 1,
        Screen::Phone => 2,
        Screen::Code => 3,
        _ => 4,
    };
    // First, so that a short terminal cuts the list of steps and not this.
    let notice = WHERE_AUDIO_GOES.iter().map(|&line| Line::from(line));
    let steps = STEPS.iter().enumerate().map(|(index, step)| {
        if index < current {
            Line::from(format!(" ✓ {step}")).style(dim())
        } else if index == current {
            Line::from(format!(" ▸ {step}"))
                .style(Style::new().fg(ACCENT).add_modifier(Modifier::BOLD))
        } else {
            Line::from(format!("   {step}")).style(dim())
        }
    });
    let lines: Vec<Line> = notice.chain([Line::default()]).chain(steps).collect();
    let block = titled(" Sign in ");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn draw_transcript(frame: &mut Frame, area: Rect, app: &App) -> u16 {
    let block = titled(" Transcript ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let paragraph = match &app.transcript {
        Some(text) => Paragraph::new(text.as_str()),
        None => Paragraph::new("The text of the recording appears here.").style(dim()),
    }
    .wrap(Wrap { trim: false });
    let lines = u16::try_from(paragraph.line_count(inner.width)).unwrap_or(u16::MAX);
    let max_scroll = lines.saturating_sub(inner.height);
    frame.render_widget(paragraph.scroll((app.scroll.min(max_scroll), 0)), inner);
    max_scroll
}

/// A rule with a title and no side borders, so that text under it can be selected with the
/// mouse without picking up border characters.
fn titled(title: &'static str) -> Block<'static> {
    Block::new()
        .borders(Borders::TOP)
        .border_style(dim())
        .title(title)
}

fn status_line(app: &App) -> Line<'static> {
    if let Some(busy) = app.busy {
        let spinner = SPINNER[app.tick % SPINNER.len()];
        return Line::from(format!("{spinner} {busy}…")).style(Style::new().fg(ACCENT));
    }
    match (&app.notice, app.trial_remaining) {
        (Some(Notice::Error(message)), _) => {
            Line::from(format!("✗ {message}")).style(Style::new().fg(Color::Red))
        }
        (Some(Notice::Info(message)), _) => Line::from(message.clone()),
        (None, Some(remaining)) if app.screen == Screen::Ready => {
            Line::from(format!("{remaining} free transcriptions left this week.")).style(dim())
        }
        _ => Line::default(),
    }
}

fn keys_for(screen: &Screen) -> &'static str {
    match screen {
        Screen::Connecting => "Esc quit",
        Screen::Ready => "Enter transcribe · ↑↓ scroll · Ctrl+U clear · Esc quit",
        _ => "Enter continue · Ctrl+U clear · Esc quit",
    }
}

/// The end of `text` that fits in `width` columns: the part being typed stays in view.
fn tail(text: &str, width: usize) -> &str {
    let mut used = 0;
    let mut start = text.len();
    for (index, character) in text.char_indices().rev() {
        used += character.width().unwrap_or(0);
        if used > width {
            break;
        }
        start = index;
    }
    text.get(start..).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    fn on(screen: Screen) -> App {
        let mut app = App::new();
        app.screen = screen;
        app.busy = None;
        app
    }

    fn drawn(app: &App, width: u16, height: u16) -> (Terminal<TestBackend>, u16) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("a test terminal");
        let mut max_scroll = 0;
        terminal
            .draw(|frame| max_scroll = draw(frame, app))
            .expect("a drawn frame");
        (terminal, max_scroll)
    }

    fn render(app: &App, width: u16, height: u16) -> (String, u16) {
        let (terminal, max_scroll) = drawn(app, width, height);
        (terminal.backend().to_string(), max_scroll)
    }

    #[test]
    fn password_is_never_drawn() {
        let mut app = on(Screen::Password {
            hint: Some("pet".to_string()),
        });
        app.input = "hunter2".to_string();
        let (screen, _) = render(&app, 80, 24);
        assert!(!screen.contains("hunter2"), "{screen}");
        assert!(screen.contains("•••••••"), "{screen}");
        assert!(screen.contains("Hint: pet"), "{screen}");
    }

    #[test]
    fn api_hash_is_never_drawn() {
        let mut app = on(Screen::ApiHash);
        app.input = "0123abcd".to_string();
        let (screen, _) = render(&app, 80, 24);
        assert!(!screen.contains("0123abcd"), "{screen}");
        assert!(screen.contains("✓ API ID"), "{screen}");
        assert!(screen.contains("▸ API hash"), "{screen}");
    }

    #[test]
    fn other_fields_show_what_is_typed() {
        let mut app = on(Screen::Phone);
        app.input = "14155550123".to_string();
        let (screen, _) = render(&app, 80, 24);
        assert!(screen.contains("│ 14155550123"), "{screen}");
        assert!(screen.contains("▸ Phone number"), "{screen}");
        assert!(screen.contains("signed out"), "{screen}");
    }

    #[test]
    fn every_sign_in_screen_says_where_the_audio_goes() {
        let screens = [
            Screen::ApiId,
            Screen::ApiHash,
            Screen::Phone,
            Screen::Code,
            Screen::Password { hint: None },
        ];
        for screen in screens {
            let (drawn, _) = render(&on(screen.clone()), 120, 30);
            assert!(
                drawn.contains("is sent to Telegram for recognition"),
                "{screen:?}: {drawn}"
            );
            assert!(drawn.contains("Premium subscribers"), "{screen:?}: {drawn}");
        }
    }

    #[test]
    fn a_short_terminal_cuts_the_steps_before_the_notice() {
        let (drawn, _) = render(&on(Screen::Phone), 80, 14);
        assert!(drawn.contains("is sent to Telegram"), "{drawn}");
        assert!(drawn.contains("Premium subscribers"), "{drawn}");
        assert!(!drawn.contains("Two-step password"), "{drawn}");
    }

    #[test]
    fn finished_login_steps_are_ticked() {
        let (screen, _) = render(&on(Screen::Code), 80, 24);
        assert!(screen.contains("✓ Phone number"), "{screen}");
        assert!(screen.contains("▸ Login code"), "{screen}");
    }

    #[test]
    fn ready_screen_shows_the_transcript_and_the_trial() {
        let mut app = on(Screen::Ready);
        app.transcript = Some("hello world".to_string());
        app.trial_remaining = Some(2);
        let (screen, max_scroll) = render(&app, 80, 24);
        assert!(screen.contains("hello world"), "{screen}");
        assert!(screen.contains("2 free transcriptions left"), "{screen}");
        assert!(screen.contains("signed in"), "{screen}");
        assert_eq!(max_scroll, 0);
    }

    #[test]
    fn long_transcripts_scroll() {
        let mut app = on(Screen::Ready);
        let words: Vec<String> = (0..400).map(|number| format!("word{number}")).collect();
        app.transcript = Some(words.join(" "));
        let (top, max_scroll) = render(&app, 60, 20);
        assert!(max_scroll > 0);
        assert!(top.contains("word0 "), "{top}");
        assert!(!top.contains("word399"), "{top}");

        app.scroll = u16::MAX;
        let (bottom, _) = render(&app, 60, 20);
        assert!(bottom.contains("word399"), "{bottom}");
        assert!(!bottom.contains("word0 "), "{bottom}");
    }

    #[test]
    fn busy_and_error_reach_the_status_line() {
        let mut app = on(Screen::Ready);
        app.busy = Some("Transcribing");
        assert!(render(&app, 80, 24).0.contains("Transcribing…"));

        app.busy = None;
        app.notice = Some(Notice::Error("the file is not Ogg audio".to_string()));
        assert!(
            render(&app, 80, 24)
                .0
                .contains("✗ the file is not Ogg audio")
        );
    }

    #[test]
    fn a_long_path_keeps_its_end_in_view() {
        let mut app = on(Screen::Ready);
        app.input = format!("/{}/note.ogg", "directory".repeat(20));
        let (screen, _) = render(&app, 40, 24);
        assert!(screen.contains("note.ogg"), "{screen}");
    }

    #[test]
    fn tiny_terminals_do_not_panic() {
        for (width, height) in [(0, 0), (1, 1), (5, 3), (20, 8)] {
            let mut app = on(Screen::Ready);
            app.input = "a.ogg".to_string();
            app.transcript = Some("text".to_string());
            // Drawn but not dumped: the test backend's text dump cannot handle a zero width.
            drawn(&app, width, height);
        }
    }

    #[test]
    fn tail_counts_columns_not_bytes() {
        assert_eq!(tail("abcdef", 3), "def");
        assert_eq!(tail("abc", 10), "abc");
        assert_eq!(tail("abc", 0), "");
        assert_eq!(tail("日本語", 4), "本語");
        assert_eq!(tail("日本語", 3), "語");
    }
}
