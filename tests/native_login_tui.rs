use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use sui::auth::{login::Prompt, LoginProvider};
use sui::config::{ProfileCfg, Transport, UiSettings};
use sui::tui::app::{App, Effect, Field, Modal, ProvForm, ProvType};
fn app() -> App {
    App::with_state(
        std::env::temp_dir(),
        std::collections::BTreeMap::from([(
            "existing".into(),
            ProfileCfg {
                base_url: Some("http://127.0.0.1:9/v1".into()),
                model: Some("old-model".into()),
                ..Default::default()
            },
        )]),
        UiSettings::default(),
    )
}
fn press(app: &mut App, key: KeyCode) {
    app.key(KeyEvent::new(key, KeyModifiers::NONE));
}
fn field(app: &mut App, field: Field) {
    let Some(Modal::Provider(form)) = &mut app.modal else {
        panic!("provider form required")
    };
    form.focus = form.fields().iter().position(|f| *f == field).unwrap();
}
fn start_login(app: &mut App, ptype: ProvType) -> u64 {
    app.modal = Some(Modal::Provider(ProvForm::new(ptype)));
    field(app, Field::SignIn);
    press(app, KeyCode::Enter);
    let Some(Modal::Login(dialog)) = &app.modal else {
        panic!("login dialog missing")
    };
    dialog.request
}
#[test]
fn all_account_providers_have_native_sign_in_and_catalog_effects() {
    for (ptype, provider) in [
        (ProvType::Codex, LoginProvider::Codex),
        (ProvType::Copilot, LoginProvider::Copilot),
    ] {
        let mut app = app();
        let request = start_login(&mut app, ptype);
        assert!(app.effects.iter().any(
            |e| matches!(e,Effect::SignIn {provider:p,request:r} if *p == provider && *r == request)
        ));
        app.login_finished(request, Ok(()));
        field(&mut app, Field::Model);
        press(&mut app, KeyCode::Enter);
        assert!(app.effects.iter().any(
            |e| matches!(e,Effect::FetchModels {transport,..} if *transport == provider.transport())
        ));
        press(&mut app, KeyCode::Esc);
        field(&mut app, Field::Save);
        press(&mut app, KeyCode::Enter);
        assert!(app
            .effects
            .iter()
            .any(|e| matches!(e,Effect::SaveProfile {kind,key,key_env,..}
            if kind.as_deref() == Some(provider.kind()) && key.is_none() && key_env.is_none())));
    }
}
#[test]
fn login_input_is_masked_kept_out_of_chat_and_late_replies_are_ignored() {
    let mut app = app();
    app.input.set("keep my task draft");
    let request = start_login(&mut app, ProvType::Codex);
    let before = app.signed_in.clone();
    app.login_prompt(
        request,
        Prompt {
            url: "https://auth.openai.com/oauth/authorize".into(),
            user_code: None,
            input_required: true,
        },
    );
    app.paste("private-authorization-code");
    assert_eq!(app.input.text(), "keep my task draft");
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 32)).unwrap();
    sui::tui::slime::freeze_clock(Some(0));
    terminal.draw(|f| sui::tui::draw::draw(f, &app)).unwrap();
    sui::tui::slime::freeze_clock(None);
    let displayed = format!("{}", terminal.backend());
    assert!(displayed.contains("Authorization input"));
    assert!(!displayed.contains("private-authorization-code"));
    app.login_finished(request + 1, Ok(()));
    assert!(matches!(&app.modal, Some(Modal::Login(_))));
    press(&mut app, KeyCode::Enter);
    assert!(app.effects.iter().any(|e| matches!(e,Effect::SignInInput {request:r,input} if *r == request && input == "private-authorization-code")));
    let Some(Modal::Login(dialog)) = &app.modal else {
        panic!()
    };
    assert!(dialog.input.text().is_empty() && dialog.submitted);
    press(&mut app, KeyCode::Esc);
    assert!(app
        .effects
        .iter()
        .any(|e| matches!(e,Effect::CancelSignIn {request:r} if *r == request)));
    app.login_finished(request, Ok(()));
    assert!(matches!(app.modal, Some(Modal::Provider(_))));
    assert_eq!(app.signed_in, before);
}
#[test]
fn local_models_need_no_key() {
    let mut app = app();
    let mut form = ProvForm::new(ProvType::Ollama);
    form.model.set("local-coder");
    app.modal = Some(Modal::Provider(form));
    field(&mut app, Field::Model);
    press(&mut app, KeyCode::Enter);
    assert!(app.effects.iter().any(
        |e| matches!(e,Effect::FetchModels {transport:Transport::Ollama,key:None,base_url,..}
        if base_url == "http://127.0.0.1:11434/v1")
    ));
    press(&mut app, KeyCode::Esc);
}
#[test]
fn signing_in_cannot_replace_credentials_during_an_active_run() {
    let mut app = app();
    app.running = true;
    app.modal = Some(Modal::Provider(ProvForm::new(ProvType::Codex)));
    field(&mut app, Field::SignIn);
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.modal, Some(Modal::Provider(_))));
    assert!(!app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::SignIn { .. })));
}

#[test]
fn custom_saved_key_works_when_editing_a_profile() {
    let mut app = app();
    let profile = ProfileCfg {
        base_url: Some("http://127.0.0.1:9/v1".into()),
        model: Some("custom-test".into()),
        api_key: Some("private-saved-key".into()),
        ..Default::default()
    };
    app.profiles.insert("custom".into(), profile.clone());
    app.modal = Some(Modal::Provider(ProvForm::from_existing(
        "custom", &profile, false,
    )));
    field(&mut app, Field::Model);
    press(&mut app, KeyCode::Enter);
    assert!(app.effects.iter().any(|e| matches!(e,
        Effect::FetchModels {transport:Transport::ChatCompletions,key,..}
        if key.as_deref() == Some("private-saved-key")
    )));
    press(&mut app, KeyCode::Esc);
    field(&mut app, Field::Test);
    press(&mut app, KeyCode::Enter);
    assert!(app.effects.iter().any(|e| matches!(e,
        Effect::Probe {transport:Transport::ChatCompletions,key,model,..}
        if key.as_deref() == Some("private-saved-key") && model == "custom-test"
    )));
}

#[test]
fn changing_a_saved_server_requires_a_separate_connection() {
    for action in [Field::Test, Field::Model, Field::Save] {
        let mut app = app();
        let original = app.profiles.get_mut("existing").unwrap();
        original.api_key = Some("only-allowed-on-original".into());
        let mut f = ProvForm::from_existing("existing", original, false);
        f.base_url.set("https://other.example/v1");
        app.modal = Some(Modal::Provider(f));
        field(&mut app, action);
        press(&mut app, KeyCode::Enter);
        assert!(
            matches!(&app.modal,Some(Modal::Provider(f)) if f.status.contains("different server"))
        );
        assert!(app.effects.is_empty());
    }
}

#[test]
fn selecting_no_auth_ignores_hidden_text_and_old_credentials() {
    let mut app = app();
    let p = app.profiles.get_mut("existing").unwrap();
    p.api_key = Some("old".into());
    let mut f = ProvForm::from_existing("existing", p, true);
    f.key.set("hidden");
    f.auth = sui::tui::app::AuthMode::None;
    app.modal = Some(Modal::Provider(f));
    field(&mut app, Field::Test);
    press(&mut app, KeyCode::Enter);
    assert!(matches!(
        app.effects.pop(),
        Some(Effect::Probe { key: None, .. })
    ));
    app.probe_done("existing", Err("untrusted error with secret".into()));
    assert!(
        matches!(&app.modal,Some(Modal::Provider(f)) if f.status.contains("check the address") && !f.status.contains("secret"))
    );
    field(&mut app, Field::Save);
    press(&mut app, KeyCode::Enter);
    assert!(matches!(
        app.effects.pop(),
        Some(Effect::SaveProfile {
            key: None,
            key_env: None,
            keep_key: false,
            ..
        })
    ));
}

#[test]
fn responses_catalog_uses_the_displayed_provider_even_without_a_configured_url() {
    let mut app = app();
    let p = app.profiles.get_mut("existing").unwrap();
    p.kind = Some("openai-responses".into());
    p.base_url = None;
    let form = ProvForm::from_existing("existing", p, false);
    assert_eq!(form.endpoint, "https://api.openai.com/v1/responses");
    app.modal = Some(Modal::Provider(form));
    field(&mut app, Field::Model);
    press(&mut app, KeyCode::Enter);
    assert!(matches!(
        app.effects.pop(),
        Some(Effect::FetchModels {
            transport: Transport::OpenaiResponses,
            ..
        })
    ));
}

#[test]
fn save_guides_new_users_instead_of_writing_invalid_profiles() {
    let mut app = app();
    let mut f = ProvForm::new(ProvType::Custom);
    f.name.set("existing");
    app.modal = Some(Modal::Provider(f));
    field(&mut app, Field::Save);
    for (expected, edit) in [("Name in use", 0), ("HTTP(S)", 1), ("Select a model", 2)] {
        press(&mut app, KeyCode::Enter);
        assert!(app.effects.is_empty());
        let Some(Modal::Provider(form)) = &mut app.modal else {
            panic!("form closed early")
        };
        assert!(form.status.contains(expected));
        match edit {
            0 => form.name.set("new"),
            1 => form.base_url.set("http://localhost:9000/v1"),
            _ => form.model.set("test"),
        }
    }
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.effects.pop(),Some(Effect::SaveProfile{name,..}) if name=="new"));
}
