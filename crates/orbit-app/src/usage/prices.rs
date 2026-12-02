//! Settings › Usage › Prices: per-model price overrides and "Map to"
//! aliases.
//!
//! A price replaces what the agent reports for that model's turns (or fills
//! in for agents that report no cost); an alias counts a model as another
//! one, in the model breakdown and for pricing. Both apply when stats are
//! read, so an edit reprices every past turn.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::{settings, update_settings};

/// `3`, `3.5`, `$0.30` → millionths of a dollar. Empty is `None`; anything
/// else unreadable or negative is an error.
pub fn parse_dollars(text: &str) -> Result<Option<u64>, ()> {
    let text = text.trim().trim_start_matches('$').trim();
    if text.is_empty() {
        return Ok(None);
    }
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty() && frac.is_empty() || frac.len() > 6 || !(whole.chars().chain(frac.chars())).all(|c| c.is_ascii_digit()) {
        return Err(());
    }
    let whole: u64 = if whole.is_empty() { 0 } else { whole.parse().map_err(|_| ())? };
    let frac: u64 = format!("{frac:0<6}").parse().map_err(|_| ())?;
    whole.checked_mul(1_000_000).and_then(|w| w.checked_add(frac)).map(Some).ok_or(())
}

/// Millionths of a dollar as the shortest plain amount: `3`, `0.3`, `1.25`.
pub fn format_dollars(micros: u64) -> String {
    let (whole, frac) = (micros / 1_000_000, micros % 1_000_000);
    if frac == 0 {
        return whole.to_string();
    }
    let frac = format!("{frac:06}");
    format!("{whole}.{}", frac.trim_end_matches('0'))
}

/// One row of the list: a model with its price, its alias, or both.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub model: String,
    pub price: Option<ModelPrice>,
    pub maps_to: Option<String>,
}

/// Every model with a price or an alias, by name.
pub fn rows(s: &UsageSettings) -> Vec<Row> {
    let mut rows: Vec<Row> = s.prices.iter().map(|p| Row { model: p.model.clone(), price: Some(p.clone()), maps_to: None }).collect();
    for alias in &s.aliases {
        match rows.iter_mut().find(|r| r.model == alias.model) {
            Some(row) => row.maps_to = Some(alias.maps_to.clone()),
            None => rows.push(Row { model: alias.model.clone(), price: None, maps_to: Some(alias.maps_to.clone()) }),
        }
    }
    rows.sort_by(|a, b| a.model.cmp(&b.model));
    rows
}

/// What a row says under its model: `$3 in · $15 out per million · counted as opus`.
pub fn describe(row: &Row) -> String {
    let mut parts = Vec::new();
    if let Some(p) = &row.price {
        let mut text = format!("${} in · ${} out", format_dollars(p.input), format_dollars(p.output));
        if let Some(read) = p.cache_read {
            text.push_str(&format!(" · ${} cache read", format_dollars(read)));
        }
        if let Some(write) = p.cache_write {
            text.push_str(&format!(" · ${} cache write", format_dollars(write)));
        }
        parts.push(text + " per million tokens");
    }
    if let Some(to) = &row.maps_to {
        parts.push(format!("counted as {to}"));
    }
    parts.join(" · ")
}

/// What the dialog's fields hold, as typed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub model: String,
    pub maps_to: String,
    pub input: String,
    pub output: String,
    pub cache_read: String,
    pub cache_write: String,
}

/// Applies a draft (replacing `previous`, the model it was opened for).
/// The error is the interface copy to show.
pub fn apply(s: &mut UsageSettings, previous: Option<&str>, draft: &Draft) -> Result<(), String> {
    let model = draft.model.trim();
    if model.is_empty() {
        return Err("Name the model, as the usage page lists it.".into());
    }
    let money = |text: &str, name: &str| parse_dollars(text).map_err(|_| format!("{name} isn’t an amount in dollars."));
    let (input, output) = (money(&draft.input, "The input price")?, money(&draft.output, "The output price")?);
    let (cache_read, cache_write) = (money(&draft.cache_read, "The cache read price")?, money(&draft.cache_write, "The cache write price")?);
    let maps_to = draft.maps_to.trim();
    let price = match (input, output) {
        (Some(input), Some(output)) => Some(ModelPrice { model: model.to_owned(), input, output, cache_read, cache_write }),
        (None, None) if cache_read.is_none() && cache_write.is_none() => None,
        _ => return Err("A price needs both the input and the output price.".into()),
    };
    if price.is_none() && maps_to.is_empty() {
        return Err("Set a price, a model to count it as, or both.".into());
    }
    if maps_to == model {
        return Err("A model can’t be counted as itself.".into());
    }
    for name in [Some(model), previous].into_iter().flatten() {
        s.prices.retain(|p| p.model != name);
        s.aliases.retain(|a| a.model != name);
    }
    s.prices.extend(price);
    if !maps_to.is_empty() {
        s.aliases.push(ModelAlias { model: model.to_owned(), maps_to: maps_to.to_owned() });
    }
    *s = std::mem::take(s).sanitized();
    Ok(())
}

/// Removes a model's price and alias.
pub fn remove(s: &mut UsageSettings, model: &str) {
    s.prices.retain(|p| p.model != model);
    s.aliases.retain(|a| a.model != model);
}

/// The list with Edit and Remove per row, and Add price.
pub fn list(cx: &App) -> AnyElement {
    let theme = cx.theme().clone();
    let rows = rows(&settings(cx));
    v_flex()
        .w_full()
        .gap_2()
        .children(rows.into_iter().map(|row| {
            let model = row.model.clone();
            let edit_row = row.clone();
            h_flex()
                .w_full()
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().truncate().child(row.model.clone()))
                        .child(div().text_xs().text_color(theme.muted_foreground).child(describe(&row))),
                )
                .child(
                    Button::new(SharedString::from(format!("price-edit-{}", row.model)))
                        .ghost()
                        .small()
                        .label("Edit…")
                        .on_click(move |_, window, cx| open(Some(edit_row.clone()), window, cx)),
                )
                .child(
                    Button::new(SharedString::from(format!("price-remove-{}", row.model)))
                        .ghost()
                        .small()
                        .label("Remove")
                        .on_click(move |_, _, cx| {
                            let model = model.clone();
                            update_settings(cx, |s| remove(s, &model));
                        }),
                )
        }))
        .child(
            h_flex().child(
                Button::new("price-add")
                    .outline()
                    .small()
                    .icon(IconName::Plus)
                    .label("Add price…")
                    .on_click(|_, window, cx| open(None, window, cx)),
            ),
        )
        .into_any_element()
}

/// The dialog that adds or edits one model's price and alias.
fn open(row: Option<Row>, window: &mut Window, cx: &mut App) {
    let price = row.as_ref().and_then(|r| r.price.clone());
    let field = |placeholder: &'static str, value: String, window: &mut Window, cx: &mut App| {
        cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
    };
    let amount = |v: Option<u64>| v.map(format_dollars).unwrap_or_default();
    let model = field("claude-opus-4-5", row.as_ref().map(|r| r.model.clone()).unwrap_or_default(), window, cx);
    let maps_to = field("Optional", row.as_ref().and_then(|r| r.maps_to.clone()).unwrap_or_default(), window, cx);
    let input = field("3", amount(price.as_ref().map(|p| p.input)), window, cx);
    let output = field("15", amount(price.as_ref().map(|p| p.output)), window, cx);
    let cache_read = field("Input price", amount(price.as_ref().and_then(|p| p.cache_read)), window, cx);
    let cache_write = field("Input price", amount(price.as_ref().and_then(|p| p.cache_write)), window, cx);
    let error: Entity<Option<String>> = cx.new(|_| None);
    let focus = model.clone();
    window.defer(cx, move |window, cx| {
        let handle = focus.read(cx).focus_handle(cx);
        handle.focus(window, cx);
    });
    let previous = row.map(|r| r.model);
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let theme = cx.theme().clone();
        let label = |text: &'static str| div().text_sm().font_weight(FontWeight::MEDIUM).child(text);
        let labelled = |text: &'static str, state: &Entity<InputState>| v_flex().flex_1().gap_1p5().child(label(text)).child(Input::new(state));
        let fields = [&model, &maps_to, &input, &output, &cache_read, &cache_write].map(|e| (*e).clone());
        let (error_state, previous) = (error.clone(), previous.clone());
        dialog
            .title(if previous.is_some() { "Edit price" } else { "Add price" })
            .w(px(480.))
            .child(
                v_flex()
                    .gap_3()
                    .child(h_flex().gap_3().child(labelled("Model", &model)).child(labelled("Map to", &maps_to)))
                    .child(h_flex().gap_3().child(labelled("Input, $ per million", &input)).child(labelled("Output, $ per million", &output)))
                    .child(
                        h_flex()
                            .gap_3()
                            .child(labelled("Cache read, $ per million", &cache_read))
                            .child(labelled("Cache write, $ per million", &cache_write)),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).child(
                        "The model as the usage page lists it. A price replaces the cost the agent reports for its turns; \
                         Map to counts the model as another one. Both apply to past turns too.",
                    ))
                    .children(error.read(cx).clone().map(|e| div().text_sm().text_color(theme.danger).child(e))),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("save-price").primary().label("Save"))),
            )
            .on_ok(move |_, _, cx| {
                let [model, maps_to, input, output, cache_read, cache_write] = fields.clone().map(|e| e.read(cx).value().to_string());
                let draft = Draft { model, maps_to, input, output, cache_read, cache_write };
                let mut next = settings(cx);
                match apply(&mut next, previous.as_deref(), &draft) {
                    Ok(()) => {
                        update_settings(cx, |s| *s = next);
                        true
                    }
                    Err(message) => {
                        error_state.update(cx, |e, cx| {
                            *e = Some(message);
                            cx.notify();
                        });
                        false
                    }
                }
            })
    });
}

#[cfg(test)]
mod tests {
    use super::{Draft, apply, describe, format_dollars, parse_dollars, remove, rows};
    use orbit_proto::UsageSettings;

    #[test]
    fn dollars_read_and_print_plainly() {
        assert_eq!(parse_dollars("3"), Ok(Some(3_000_000)));
        assert_eq!(parse_dollars(" $0.30 "), Ok(Some(300_000)));
        assert_eq!(parse_dollars(".5"), Ok(Some(500_000)));
        assert_eq!(parse_dollars(""), Ok(None));
        assert_eq!(parse_dollars("-1"), Err(()));
        assert_eq!(parse_dollars("1.2345678"), Err(()));
        assert_eq!(parse_dollars("abc"), Err(()));
        assert_eq!(parse_dollars("."), Err(()));
        assert_eq!(format_dollars(3_000_000), "3");
        assert_eq!(format_dollars(1_250_000), "1.25");
        assert_eq!(format_dollars(300_000), "0.3");
    }

    #[test]
    fn a_draft_sets_a_price_an_alias_or_both_and_renames_cleanly() {
        let mut s = UsageSettings::default();
        let draft = Draft { model: "gpt-5-codex".into(), input: "1.25".into(), output: "10".into(), ..Default::default() };
        apply(&mut s, None, &draft).unwrap();
        assert_eq!(s.prices[0].input, 1_250_000);
        let alias = Draft { model: "claude-opus-4-5".into(), maps_to: "opus".into(), ..Default::default() };
        apply(&mut s, None, &alias).unwrap();
        let listed = rows(&s);
        assert_eq!(listed.len(), 2);
        assert_eq!(describe(&listed[0]), "counted as opus");
        assert_eq!(describe(&listed[1]), "$1.25 in · $10 out per million tokens");
        // Renaming a row replaces it.
        let renamed = Draft { model: "gpt-5".into(), input: "1".into(), output: "8".into(), ..Default::default() };
        apply(&mut s, Some("gpt-5-codex"), &renamed).unwrap();
        assert_eq!(s.prices.iter().map(|p| p.model.as_str()).collect::<Vec<_>>(), ["gpt-5"]);
        remove(&mut s, "claude-opus-4-5");
        assert!(s.aliases.is_empty());
    }

    #[test]
    fn a_draft_explains_what_is_wrong() {
        let mut s = UsageSettings::default();
        let err = |d: Draft| apply(&mut UsageSettings::default(), None, &d).unwrap_err();
        assert!(err(Draft::default()).starts_with("Name the model"));
        assert!(err(Draft { model: "m".into(), ..Default::default() }).starts_with("Set a price"));
        assert!(err(Draft { model: "m".into(), input: "3".into(), ..Default::default() }).contains("both"));
        assert!(err(Draft { model: "m".into(), input: "x".into(), output: "1".into(), ..Default::default() }).contains("input price"));
        assert!(err(Draft { model: "m".into(), maps_to: "m".into(), ..Default::default() }).contains("itself"));
        assert!(apply(&mut s, None, &Draft { model: "m".into(), maps_to: "n".into(), ..Default::default() }).is_ok());
    }
}
