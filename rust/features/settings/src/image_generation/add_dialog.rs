//! "Add model by ID": the provider, the model's ID and what the provider's own API needs with it.

use super::*;

fn labelled(label: &str, control: El, look: &Look) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(text(label.to_owned()).font(look.t.small).color(look.p.text2))
        .child(control)
}

pub(super) fn add_dialog<H: SettingsHost + 'static>(host: &H, look: &Look, viewport: (f32, f32)) -> El {
    let (p, t) = (&look.p, &look.t);
    let page = ui(host);
    let add = &page.add;
    let busy = page.locked(&Lock::Add);
    let provider = add.provider;
    let entry = |label: &str, value: &str, checked| MenuEntry::Option { item: MenuItem::new(value, label), checked };
    let select = |which: OpenMenu, key: &'static str, label: &str, shown: &str| {
        let open = page.open_menu == Some(which);
        let toggle = move |h: &mut H| toggle_menu(h, which);
        select_trigger(key, label, shown, open, (SelectSize::Default, busy), toggle, p, t).w_full().min_w(0.0)
    };
    let providers: Vec<MenuEntry> =
        IMAGE_GENERATION_PROVIDER_IDS.iter().map(|id| entry(id.display_name(), id.as_str(), *id == provider)).collect();
    let choose_provider = |h: &mut H, id: &str| {
        if let Some(provider) = ImageGenerationProviderId::parse(id) {
            change_add_provider(h, provider);
        }
    };
    let provider_select = row()
        .w_full()
        .child(select(OpenMenu::AddProvider, ADD_PROVIDER_KEY, "Provider for the new model", provider.display_name()))
        .children(open_menu(host, OpenMenu::AddProvider, ADD_PROVIDER_KEY, &providers, choose_provider, look));
    let example = match provider {
        ImageGenerationProviderId::Openrouter => "vendor/model",
        ImageGenerationProviderId::Replicate => "owner/model",
        ImageGenerationProviderId::Fal => "fal-ai/endpoint",
    };
    let id = input(
        ADD_ID_KEY,
        "Model ID",
        &add.id,
        |h: &mut H| &mut ui_mut(h).add.id,
        example,
        (add.shown_error().is_some(), busy),
        Focus { focused: add.id_focused, set: |h: &mut H, on| ui_mut(h).add.id_focused = on },
        p,
        t,
    );
    let name = input(
        ADD_NAME_KEY,
        "Name (optional)",
        &add.name,
        |h: &mut H| &mut ui_mut(h).add.name,
        "",
        (false, busy),
        Focus { focused: add.name_focused, set: |h: &mut H, on| ui_mut(h).add.name_focused = on },
        p,
        t,
    );
    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(labelled("Provider", provider_select, look))
        .child(labelled("Model ID", id.w_full(), look))
        .child(labelled("Name (optional)", name.w_full(), look));
    if provider == ImageGenerationProviderId::Fal {
        let endpoint = input(
            ADD_ENDPOINT_KEY,
            "Edit endpoint (optional)",
            &add.endpoint,
            |h: &mut H| &mut ui_mut(h).add.endpoint,
            "fal-ai/endpoint/edit",
            (false, busy),
            Focus { focused: add.endpoint_focused, set: |h: &mut H, on| ui_mut(h).add.endpoint_focused = on },
            p,
            t,
        );
        body = body.child(labelled("Edit endpoint (optional)", endpoint.w_full(), look));
    }
    if reference_field_applies(add) {
        let fal = provider == ImageGenerationProviderId::Fal;
        let none = if fal { "Default (image_urls)" } else { "None" };
        let fields: Vec<&str> = if fal {
            [FalReferenceField::ImageUrls, FalReferenceField::ImageUrl].map(FalReferenceField::as_str).to_vec()
        } else {
            REPLICATE_REFERENCE_FIELDS.iter().map(|field| field.as_str()).collect()
        };
        let value = add.reference_field.as_str();
        let entries: Vec<MenuEntry> = std::iter::once(entry(none, NO_REFERENCE_FIELD, value == NO_REFERENCE_FIELD))
            .chain(fields.into_iter().map(|field| entry(field, field, field == value)))
            .collect();
        let shown = if value == NO_REFERENCE_FIELD { none } else { value };
        let choose = |h: &mut H, id: &str| ui_mut(h).add.reference_field = id.to_owned();
        let control = row()
            .w_full()
            .child(select(OpenMenu::AddReference, ADD_REFERENCE_KEY, "Reference image input", shown))
            .children(open_menu(host, OpenMenu::AddReference, ADD_REFERENCE_KEY, &entries, choose, look));
        body = body.child(labelled("Reference image input (optional)", control, look));
    }
    if provider == ImageGenerationProviderId::Openrouter {
        let toggle = switch(
            ADD_TAKES_REFERENCES_KEY,
            "Takes reference images",
            add.takes_references,
            |h: &mut H| {
                let add = &mut ui_mut(h).add;
                add.takes_references = !add.takes_references;
            },
            p,
        );
        body = body.child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(note("Takes reference images", p.text2, look))
                .child(when_idle(toggle, busy)),
        );
    }
    if let Some(error) = add.shown_error() {
        body = body.child(
            note(error, p.status(Tone::Red).ink, look)
                .key(field_error_key(ADD_ID_KEY))
                .role("alert")
                .label(error.to_owned()),
        );
    }
    let mut state = add.dialog.clone();
    state.busy = busy;
    let blocked = js::trim(&add.id.text).is_empty().then_some("Enter a model ID to add this model.");
    let footer = dialog_footer_explained(
        DialogActions {
            key: ADD_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some("Add model"),
            confirm_hidden: false,
            confirm_disabled: blocked.is_some(),
            confirm_destructive: false,
            on_cancel: Box::new(|host: &mut H, tx: &mut Tx| close_add(host, tx)),
            on_confirm: Box::new(|host: &mut H, tx: &mut Tx| add_model(host, tx)),
        },
        blocked,
        &state,
        p,
        t,
    );
    let submit = SubmitOnEnter::new(|host: &mut H, tx: &mut Tx| add_model(host, tx));
    dialog_submitting(
        (blocked.is_none() && !busy).then_some(submit),
        None,
        DialogFrame {
            key: ADD_DIALOG_KEY,
            title: "Add model by ID",
            description: Some(
                "Add a model not in the lists yet. Aiden checks the ID format here; the provider validates the rest.",
            ),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        body,
        Some(footer),
        |host: &mut H, tx: &mut Tx| close_add(host, tx),
        &look.m,
        p,
        t,
    )
}
