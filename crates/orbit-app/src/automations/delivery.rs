//! The webhook delivery inspector: one request in full, in a sheet over the
//! Automations page. What came in (method, path, query, headers with
//! credentials masked, the body), what it made (the prompt it renders, the
//! template fields it lacked) and whether its signature checked out.

use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Placement, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::{format, ui};

/// Opens the inspector on `detail`.
pub fn open(detail: DeliveryDetail, window: &mut Window, cx: &mut App) {
    let title = format!("{} {}", detail.method, short_path(&detail.path));
    window.open_sheet_at(Placement::Right, cx, move |sheet, _, cx| {
        sheet
            .size(rems(40.))
            .resizable(true)
            .title(h_flex().gap_2().child(Icon::new(IconName::Inspector).small()).child(title.clone()))
            .child(body(&detail, cx))
    });
}

/// A hook path without its secret token.
fn short_path(path: &str) -> String {
    match path.rsplit_once('/') {
        Some((head, tail)) if tail.len() >= 16 => format!("{head}/…"),
        _ => path.to_owned(),
    }
}

/// The body, pretty-printed when it is JSON.
pub fn pretty_body(body: &str) -> String {
    match sonic_rs::from_str::<sonic_rs::Value>(body.trim()) {
        Ok(v) if !body.trim().is_empty() => sonic_rs::to_string_pretty(&v).unwrap_or_else(|_| body.to_owned()),
        _ => body.to_owned(),
    }
}

fn mono_block(id: &'static str, text: String, cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .id(id)
        .max_h(rems(22.))
        .overflow_y_scroll()
        .px_2()
        .py_1p5()
        .rounded(theme.radius)
        .bg(theme.muted)
        .text_xs()
        .font_family(theme.mono_font_family.clone())
        .child(text)
        .into_any_element()
}

fn body(d: &DeliveryDetail, cx: &App) -> AnyElement {
    let theme = cx.theme().clone();
    let now = now_ms();
    let signature_color = match d.signature {
        SignatureCheck::Verified => theme.success,
        SignatureCheck::Failed => theme.danger,
        SignatureCheck::NotChecked => theme.muted_foreground,
    };
    let fact = |label: &'static str, value: AnyElement| {
        h_flex()
            .gap_3()
            .text_sm()
            .child(div().w(rems(7.)).flex_none().text_color(theme.muted_foreground).child(label))
            .child(div().flex_1().min_w_0().child(value))
    };
    let outcome = match &d.delivery.outcome {
        DeliveryOutcome::Filtered(why) | DeliveryOutcome::Refused(why) => format!("{} · {why}", d.delivery.outcome.label()),
        other => other.label().to_owned(),
    };
    let facts = v_flex()
        .gap_1p5()
        .child(fact("Received", div().child(format::relative_time(d.delivery.received_ms, now)).into_any_element()))
        .child(fact("Outcome", div().child(outcome.replace('_', " ")).into_any_element()))
        .child(fact("Signature", div().text_color(signature_color).child(d.signature.label()).into_any_element()))
        .when(!d.query.is_empty(), |el| {
            el.child(fact("Query", div().font_family(theme.mono_font_family.clone()).child(d.query.clone()).into_any_element()))
        });
    let headers = v_flex().gap_0p5().children(d.headers.iter().map(|(k, v)| {
        h_flex()
            .gap_2()
            .text_xs()
            .font_family(theme.mono_font_family.clone())
            .child(div().flex_none().text_color(theme.muted_foreground).child(format!("{k}:")))
            .child(div().flex_1().min_w_0().truncate().child(v.clone()))
    }));
    let body_text = pretty_body(&d.body);
    let cut = (d.body_bytes as usize) > d.body.len();
    let missing = (!d.missing.is_empty()).then(|| {
        h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(theme.radius)
            .bg(theme.warning.opacity(0.1))
            .text_sm()
            .child(Icon::new(IconName::TriangleAlert).small().text_color(theme.warning))
            .child(div().flex_1().child(format!(
                "The request has no {}: {} empty in the prompt.",
                d.missing.join(", "),
                if d.missing.len() == 1 { "it is" } else { "they are" }
            )))
    });
    let prompt = d.prompt.clone();
    v_flex()
        .id("delivery-inspector")
        .size_full()
        .overflow_y_scroll()
        .gap_5()
        .px_1()
        .pb_4()
        .child(facts)
        .children(missing)
        .child(
            v_flex()
                .gap_1p5()
                .child(
                    h_flex()
                        .child(ui::section_label("Prompt it renders", cx).px_0().pt_0())
                        .child(div().flex_1())
                        .child(Clipboard::new("delivery-prompt-copy").value(prompt.clone())),
                )
                .child(mono_block("delivery-prompt", prompt, cx)),
        )
        .child(
            v_flex()
                .gap_1p5()
                .child(
                    h_flex()
                        .child(ui::section_label(format!("Body · {}", format::bytes(d.body_bytes)), cx).px_0().pt_0())
                        .child(div().flex_1())
                        .child(Clipboard::new("delivery-body-copy").value(d.body.clone())),
                )
                .child(mono_block("delivery-body", body_text, cx))
                .when(cut, |el| el.child(div().text_xs().text_color(theme.muted_foreground).child("Only the first 256 KB is shown."))),
        )
        .child(v_flex().gap_1p5().child(ui::section_label(format!("Headers · {}", d.headers.len()), cx).px_0().pt_0()).child(headers))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{pretty_body, short_path};

    #[test]
    fn paths_hide_their_token_and_bodies_read_as_json() {
        assert_eq!(short_path("/hooks/0123456789abcdef0123"), "/hooks/…");
        assert_eq!(short_path("/hooks/x"), "/hooks/x");
        assert_eq!(pretty_body("{\"a\":1}"), "{\n  \"a\": 1\n}");
        assert_eq!(pretty_body("plain"), "plain");
    }
}
