//! One Bot that lacks its model or its folder when Bots start does not stop the others.

use super::*;

fn started(app: &AppFixture) -> BotApplicationService {
    let service = AppFixture::build_service(&app.ports, false, false, None, None, None, None, None, None);
    service.initialize().unwrap();
    service
}

fn full_access(model_of: &AppFixture, bot_id: &str) -> UpdateBotAccessInput {
    UpdateBotAccessInput {
        audience_id: "device:a".into(),
        bot_id: bot_id.into(),
        expected_revision: model_of.st.lock().unwrap().policies.get(bot_id).unwrap().revision.clone(),
        refuse_drifted_grants: None,
        no_wider_than_full: false,
        access: AppBotAccessUpdate {
            access_mode: "full".into(),
            catalog_revision: CATALOG_REVISION.into(),
            confirmed_foreground: Some(true),
            web_search_enabled: None,
            provider_id: None,
            model_id: None,
            custom: None,
            vision_model: None,
        },
    }
}

#[test]
fn a_bot_without_a_model_does_not_stop_the_others() {
    let app = AppFixture::new(vec![make_bot("bot:lost"), make_bot("bot:kept")], false, false);
    app.service.initialize().unwrap();
    app.st.lock().unwrap().model_authorities.remove("bot:lost");
    app.st.lock().unwrap().catalog_refused = true;

    let service = started(&app);
    assert_eq!(service.list().unwrap().len(), 2);
    assert_eq!(service.bot_problem("bot:kept"), None);
    assert_eq!(service.bot_problem("bot:lost"), Some(BotStartProblem::Model));
    assert_eq!(service.check_bot_problem("bot:lost").unwrap(), Some(BotStartProblem::Model));

    // Saving its access is what the person is asked to do.
    app.st.lock().unwrap().catalog_refused = false;
    service.update_bot_access(&full_access(&app, "bot:lost")).unwrap();
    assert_eq!(service.bot_problem("bot:lost"), None);
}

#[test]
fn a_bot_whose_folder_is_gone_does_not_stop_the_others() {
    let app = AppFixture::new(vec![make_bot("bot:lost"), make_bot("bot:kept")], false, false);
    app.service.initialize().unwrap();
    app.st.lock().unwrap().missing_folders.insert("bot:lost".into());

    let service = started(&app);
    assert_eq!(service.list().unwrap().len(), 2);
    assert_eq!(service.bot_problem("bot:kept"), None);
    assert_eq!(service.bot_problem("bot:lost"), Some(BotStartProblem::Folder));

    app.st.lock().unwrap().missing_folders.clear();
    assert_eq!(service.bot_problem("bot:lost"), None, "the folder was put back");
}

#[test]
fn a_skill_key_that_cannot_be_read_stops_no_bot_that_has_its_model() {
    let app = AppFixture::new(vec![make_bot("bot:a"), make_bot("bot:b")], false, false);
    app.service.initialize().unwrap();
    app.st.lock().unwrap().catalog_refused = true;

    let service = started(&app);
    assert_eq!(service.list().unwrap().len(), 2);
    assert_eq!((service.bot_problem("bot:a"), service.bot_problem("bot:b")), (None, None));
}
