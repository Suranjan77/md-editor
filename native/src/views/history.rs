//! Scrubbable Note History modal: merges local checkpoints (`note_snapshots`) and Git commits.

use iced::widget::{Space, button, column, container, row, scrollable, text};
use iced::{Alignment, Background, Border, Element, Length, Renderer, Theme};
use md_editor_core::history::HistorySource;

use crate::design::metrics::{RADIUS_MD, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3};
use crate::design::{TextRole, tokens};
use crate::messages::ShellMessage;
use crate::ui::{Button, ButtonVariant, dialog, ellipsize_single_line};
use crate::ui_state::NoteHistoryState;

pub fn view<'a>(state: &'a NoteHistoryState) -> Element<'a, ShellMessage, Theme, Renderer> {
    let t = tokens();

    let list_col: Element<'a, ShellMessage, Theme, Renderer> = if state.entries.is_empty() {
        container(
            text("No checkpoints or Git commits recorded yet for this note.")
                .size(TextRole::Body.size())
                .color(t.fg_tertiary),
        )
        .padding(SPACE_3)
        .into()
    } else {
        let mut items = column![].spacing(SPACE_1);
        for (idx, entry) in state.entries.iter().enumerate() {
            let selected = idx == state.selected;
            let badge = match entry.source {
                HistorySource::Snapshot(_) => "Snap",
                HistorySource::GitCommit(_) => "Git",
            };
            let badge_color = match entry.source {
                HistorySource::Snapshot(_) => t.accent,
                HistorySource::GitCommit(_) => t.status_success,
            };
            let when = format_epoch(entry.timestamp);
            let (label, _) = ellipsize_single_line(&entry.label, 34);
            let item = button(
                column![
                    row![
                        text(badge)
                            .size(TextRole::Label.size())
                            .font(TextRole::Label.font())
                            .color(badge_color),
                        Space::new().width(Length::Fill),
                        text(when)
                            .size(TextRole::Caption.size())
                            .color(t.fg_tertiary),
                    ]
                    .align_y(Alignment::Center),
                    text(label)
                        .size(TextRole::Caption.size())
                        .color(if selected {
                            t.fg_primary
                        } else {
                            t.fg_secondary
                        }),
                ]
                .spacing(2),
            )
            .width(Length::Fill)
            .padding([SPACE_2, SPACE_3])
            .style(move |_, status| {
                let bg = if selected {
                    t.accent_muted
                } else if matches!(status, button::Status::Hovered) {
                    t.bg_raised
                } else {
                    iced::Color::TRANSPARENT
                };
                button::Style {
                    background: Some(Background::Color(bg)),
                    border: Border {
                        radius: RADIUS_SM.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }
            })
            .on_press(ShellMessage::SelectNoteHistory(idx));
            items = items.push(item);
        }
        scrollable(items).height(Length::Fill).into()
    };

    let preview = container(
        scrollable(
            text(&state.preview)
                .size(TextRole::MonoBody.size())
                .font(TextRole::MonoBody.font())
                .color(t.fg_primary),
        )
        .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .padding(SPACE_3)
    .style(move |_| container::Style {
        background: Some(Background::Color(t.bg_canvas)),
        border: Border {
            color: t.border_subtle,
            width: 1.0,
            radius: RADIUS_MD.into(),
        },
        ..Default::default()
    });

    let body = row![
        container(list_col)
            .width(Length::Fixed(240.0))
            .height(Length::Fill)
            .padding(SPACE_1)
            .style(move |_| container::Style {
                background: Some(Background::Color(t.bg_surface)),
                border: Border {
                    color: t.border_subtle,
                    width: 1.0,
                    radius: RADIUS_MD.into(),
                },
                ..Default::default()
            }),
        preview,
    ]
    .spacing(SPACE_3)
    .height(Length::Fixed(400.0));

    let mut actions = vec![
        Button::new("Close")
            .variant(ButtonVariant::Ghost)
            .on_press(ShellMessage::CloseNoteHistory)
            .build(),
    ];
    if !state.entries.is_empty() {
        actions.push(
            Button::new("Restore this version")
                .variant(ButtonVariant::Primary)
                .on_press(ShellMessage::RestoreNoteHistory)
                .build(),
        );
    }

    let (short_path, _) = ellipsize_single_line(&state.path, 48);
    let title = format!("Note History — {short_path}");
    dialog(
        &title,
        body,
        actions,
        ShellMessage::CloseNoteHistory,
        Some(760.0),
        1.0,
    )
}

fn format_epoch(secs: i64) -> String {
    chrono::DateTime::from_timestamp(secs, 0)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| secs.to_string())
}
