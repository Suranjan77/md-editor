//! Floating PDF text-selection popover and Folio skeleton loading placeholder for slow PDF pages.

use iced::widget::{Space, button, column, container, row, text};
use iced::{Alignment, Background, Border, Element, Length, Renderer, Theme};
use md_editor_core::pdf::PdfAnnotationColor;

use crate::design::metrics::{
    BORDER_WIDTH, ControlSize, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3, SPACE_4,
};
use crate::design::{ContentHue, TextRole, fade, tokens};
use crate::messages::{Message, PdfMessage};
use crate::ui::{Button, Icon, IconButton, TooltipPosition, popover, with_tooltip};

fn hue_for(color: PdfAnnotationColor) -> ContentHue {
    match color {
        PdfAnnotationColor::Yellow => ContentHue::Yellow,
        PdfAnnotationColor::Green => ContentHue::Green,
        PdfAnnotationColor::Blue => ContentHue::Blue,
        PdfAnnotationColor::Pink => ContentHue::Pink,
        PdfAnnotationColor::Orange => ContentHue::Orange,
    }
}

/// Floating action pill shown above the PDF canvas whenever text is selected:
/// Highlight swatches, Quote to Companion Note, Copy, and Dismiss.
pub fn selection_popover<'a>() -> Element<'a, Message, Theme, Renderer> {
    use PdfAnnotationColor as C;
    let mut items: Vec<Element<'a, Message, Theme, Renderer>> = Vec::new();
    for color in [C::Yellow, C::Green, C::Blue, C::Pink, C::Orange] {
        let hue = hue_for(color);
        let fill = hue.color(tokens().is_dark);
        let size = ControlSize::Sm.height() - 4.0;
        let chip = button(Space::new())
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .on_press(Message::Pdf(PdfMessage::CreateHighlight(color)))
            .style(move |_, status| {
                let t = tokens();
                button::Style {
                    background: Some(Background::Color(fill)),
                    border: Border {
                        color: if matches!(status, button::Status::Hovered) {
                            t.fg_primary
                        } else {
                            t.border_control
                        },
                        width: BORDER_WIDTH,
                        radius: RADIUS_SM.into(),
                    },
                    ..Default::default()
                }
            });
        items.push(with_tooltip(
            chip,
            &format!("Highlight {}", hue.label().to_lowercase()),
            None,
            TooltipPosition::Bottom,
        ));
    }

    items.push(
        Button::ghost("Note")
            .size(ControlSize::Sm)
            .icon(Icon::Pencil)
            .on_press(Message::Pdf(PdfMessage::QuickNoteSelection))
            .build(),
    );
    items.push(
        Button::ghost("Quote")
            .size(ControlSize::Sm)
            .icon(Icon::TextLoose)
            .on_press(Message::Pdf(PdfMessage::QuoteSelectionToCompanion))
            .build(),
    );
    items.push(
        Button::ghost("Copy")
            .size(ControlSize::Sm)
            .icon(Icon::Copy)
            .on_press(Message::Pdf(PdfMessage::CopySelection))
            .build(),
    );
    items.push(
        IconButton::new(Icon::X, "Clear selection")
            .tooltip_position(TooltipPosition::Bottom)
            .size(ControlSize::Sm)
            .on_press(Message::Pdf(PdfMessage::SelectionCleared))
            .build(),
    );

    let bar = popover(row(items).spacing(SPACE_1).align_y(Alignment::Center), None);
    container(bar)
        .width(Length::Fill)
        .padding([SPACE_3, SPACE_4])
        .align_x(Alignment::Center)
        .into()
}

/// A page-sized Folio skeleton placeholder with subtle shimmer bars so slow PDF
/// pages never jump layout and clearly read as loading.
pub fn placeholder_page<'a>(
    index: usize,
    (w, h): (f32, f32),
) -> Element<'a, Message, Theme, Renderer> {
    let t = tokens();
    let role = TextRole::Caption;
    let bar_color = fade(t.fg_tertiary, 0.14);
    let inner_w = (w - 64.0).max(80.0);
    let bar = |frac: f32, height: f32| {
        container(Space::new())
            .width(Length::Fixed(inner_w * frac))
            .height(Length::Fixed(height))
            .style(move |_| container::Style {
                background: Some(Background::Color(bar_color)),
                border: Border {
                    radius: RADIUS_SM.into(),
                    ..Default::default()
                },
                ..Default::default()
            })
    };

    let skeleton = column![
        bar(0.42, 14.0),
        Space::new().height(Length::Fixed(SPACE_3)),
        bar(0.95, 9.0),
        bar(0.88, 9.0),
        bar(0.92, 9.0),
        bar(0.64, 9.0),
        Space::new().height(Length::Fixed(SPACE_4)),
        text(format!("Rendering page {}…", index + 1))
            .size(role.size())
            .font(role.font())
            .color(t.fg_tertiary),
    ]
    .spacing(SPACE_2)
    .width(Length::Fixed(inner_w));

    container(skeleton)
        .width(Length::Fixed(w))
        .height(Length::Fixed(h))
        .center_x(Length::Fixed(w))
        .center_y(Length::Fixed(h))
        .style(|_| container::Style {
            background: Some(Background::Color(tokens().bg_raised)),
            border: Border {
                color: tokens().border_subtle,
                width: BORDER_WIDTH,
                radius: 0.0.into(),
            },
            ..Default::default()
        })
        .into()
}
