//! port-of: renderer/main/bots/bot-profile-photo.test.tsx

use aiden_feature_bots::Look;
use aiden_feature_bots::bot_create_flow::BotDefinition;
use aiden_feature_bots::bot_profile_photo::{
    BotAvatarPhotoMarker, BotAvatarUploadRequest, BotPhotoStore, BotPhotoUi, BotProfilePhotoHost,
    BotRendererCanonicalPhoto, ChosenPhotoFile, PHOTO_INPUT_KEY, base64_encode, bot_profile_photo_panel, choose_photo,
    complete_remove_photo, complete_set_photo,
};
use aiden_feature_bots::sprite::BotAvatar;
use aiden_rune_test::{Harness, Node};
use aiden_theme::Scheme;
use aiden_ui::{Motion, Pal, Type};
use rune::{Cx, El};

fn look() -> Look {
    Look { p: Pal::fallback(Scheme::Light), t: Type::at(14.0, 12.0), m: Motion::new(true) }
}

fn bot_fixture() -> BotDefinition {
    BotDefinition {
        id: "bot-1".to_owned(),
        revision: "rev-1".to_owned(),
        name: "Planner".to_owned(),
        description: "Plans trips".to_owned(),
        instructions: "Plan trips.".to_owned(),
        avatar: BotAvatar::default(),
        created_at: 1,
        updated_at: 1,
    }
}

const PNG_BYTES: [u8; 4] = [137, 80, 78, 71];
const PNG_BASE64: &str = "iVBORw==";

fn chosen_photo() -> BotRendererCanonicalPhoto {
    BotRendererCanonicalPhoto {
        asset_revision: "photo-2".to_owned(),
        data_url: format!("data:image/png;base64,{PNG_BASE64}"),
    }
}

fn existing_photo() -> BotRendererCanonicalPhoto {
    BotRendererCanonicalPhoto {
        asset_revision: "photo-1".to_owned(),
        data_url: "data:image/png;base64,AAAA".to_owned(),
    }
}

pub(super) struct TestHost {
    ui: BotPhotoUi,
    pub(super) bot: Option<BotDefinition>,
    store: BotPhotoStore,
    set_calls: Vec<(String, BotAvatarUploadRequest)>,
    remove_calls: Vec<String>,
    toasts: Vec<String>,
    invalidations: usize,
    picker_requests: usize,
    pending_set: Option<(String, BotAvatarUploadRequest)>,
    pending_remove: Option<String>,
}

impl TestHost {
    pub(super) fn new(initial: Option<BotRendererCanonicalPhoto>) -> Self {
        let mut store = BotPhotoStore::new();
        if let Some(photo) = initial {
            store.seed("bot-1", photo);
        }
        Self {
            ui: BotPhotoUi::default(),
            bot: Some(bot_fixture()),
            store,
            set_calls: Vec::new(),
            remove_calls: Vec::new(),
            toasts: Vec::new(),
            invalidations: 0,
            picker_requests: 0,
            pending_set: None,
            pending_remove: None,
        }
    }

    /// The held write lands: the store accepts the upload, or refuses it.
    fn land_pending_set(&mut self) -> Result<(), String> {
        let Some((bot_id, upload)) = self.pending_set.take() else {
            return Err("no pending photo write".to_owned());
        };
        self.store.put(&bot_id, &upload).map(|_| ())
    }

    /// The held removal lands.
    fn land_pending_remove(&mut self) -> Result<(), String> {
        let Some(bot_id) = self.pending_remove.take() else {
            return Err("no pending photo removal".to_owned());
        };
        self.store.remove(&bot_id);
        Ok(())
    }
}

impl BotProfilePhotoHost for TestHost {
    fn photo_ui(&self) -> &BotPhotoUi {
        &self.ui
    }

    fn photo_ui_mut(&mut self) -> &mut BotPhotoUi {
        &mut self.ui
    }

    fn bot(&self) -> Option<BotDefinition> {
        self.bot.clone()
    }

    fn canonical_photo(&self, bot_id: &str) -> Option<BotRendererCanonicalPhoto> {
        self.store.get(bot_id)
    }

    fn set_photo(&mut self, bot_id: &str, upload: BotAvatarUploadRequest) -> Option<Result<(), String>> {
        self.set_calls.push((bot_id.to_owned(), upload.clone()));
        self.pending_set = Some((bot_id.to_owned(), upload));
        // Held open: the avatar only changes after the write lands and the cache reloads.
        None
    }

    fn remove_photo(&mut self, bot_id: &str) -> Option<Result<(), String>> {
        self.remove_calls.push(bot_id.to_owned());
        self.pending_remove = Some(bot_id.to_owned());
        None
    }

    fn invalidate_bot_canonical_photos(&mut self) {
        self.invalidations += 1;
    }

    fn toast_error(&mut self, message: &str) {
        self.toasts.push(message.to_owned());
    }

    fn open_photo_picker(&mut self) {
        self.picker_requests += 1;
    }

    fn save_look(&mut self, bot_id: &str, avatar: BotAvatar) {
        if let Some(bot) = &mut self.bot
            && bot.id == bot_id
        {
            bot.avatar = avatar;
        }
    }
}

const VIEWPORT: (f32, f32) = (900.0, 700.0);

fn panel_view(state: &TestHost, _cx: &mut Cx<TestHost>) -> El {
    bot_profile_photo_panel(state, &look())
}

pub(super) fn mount(host: TestHost) -> Harness<TestHost> {
    let mut h = Harness::mount(host, panel_view, VIEWPORT, false);
    h.settle();
    h
}

fn node_by_key_any<S: 'static>(h: &Harness<S>, key: &str) -> Option<Node> {
    let suffix = format!("/{key}");
    h.elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&suffix)))
        .map(|info| Node { info })
}

fn subtree_elements<S>(h: &Harness<S>, root: &Node) -> Vec<rune::ElementInfo> {
    let prefix = format!("{}/", root.info.path);
    h.elements().into_iter().filter(|e| e.path == root.info.path || e.path.starts_with(&prefix)).collect()
}

/// `img[src]` from the avatar the look section renders: the canonical photo's data URL passed to
/// `BotAvatar`, or `None` when it falls back to its face.
fn avatar_src(h: &Harness<TestHost>) -> Option<String> {
    let node = node_by_key_any(h, "bot-look-avatar").expect("avatar");
    let (x, y) = node.center();
    let picked =
        h.rt.element_at_in("bot-look-avatar", x, y).or_else(|| h.rt.element_at(x, y)).expect("avatar is drawn");
    let marker = picked.data::<BotAvatarPhotoMarker>().expect("avatar photo marker");
    marker.0.clone()
}

pub(super) fn click_role(h: &mut Harness<TestHost>, role: &str, name: &str) {
    let node = h.by_role(role, name).unwrap_or_else(|| panic!("missing {role} {name:?}"));
    h.click_node(&node);
    h.settle();
}

/// Opens the look popover at the top of the Bot's settings and returns its photo buttons.
pub(super) fn open_photo_menu(h: &mut Harness<TestHost>) -> Vec<String> {
    click_role(h, "button", "Change Planner’s look");
    let popover = h.by_role("dialog", "Planner’s look").expect("look popover");
    subtree_elements(h, &popover)
        .into_iter()
        .filter(|element| element.role == "button")
        .filter_map(|element| element.label.or(element.text))
        .filter(|name| name.contains("photo"))
        .collect()
}

fn pick_file(h: &mut Harness<TestHost>, file: ChosenPhotoFile) {
    assert!(node_by_key_any(h, PHOTO_INPUT_KEY).is_some(), "the photo picker is mounted");
    h.update(|host, _| choose_photo(host, file));
    h.settle();
}

/// ts: Choose photo sends the picked PNG to the Bot and the avatar shows it
#[test]
fn choose_photo_sends_the_picked_png_to_the_bot_and_the_avatar_shows_it() {
    assert_eq!(base64_encode(&PNG_BYTES), PNG_BASE64);
    let host = TestHost::new(None);
    let mut h = mount(host);
    assert_eq!(avatar_src(&h), None);

    let items = open_photo_menu(&mut h);
    assert_eq!(items, vec!["Choose photo".to_owned(), "Remove photo".to_owned()]);
    click_role(&mut h, "button", "Choose photo");
    assert_eq!(h.state().picker_requests, 1, "Choose photo opens the picker");
    pick_file(&mut h, ChosenPhotoFile::new("planner.png", "image/png", PNG_BYTES.to_vec()));

    let writes = &h.state().set_calls;
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].0, "bot-1");
    assert_eq!(
        serde_json::to_value(&writes[0].1).expect("serializes"),
        serde_json::json!({ "mimeType": "image/png", "data": PNG_BASE64 })
    );
    // The write has not landed yet: the avatar still shows its face.
    assert_eq!(avatar_src(&h), None);
    assert!(node_by_key_any(&h, "avatar-photo").is_none());

    h.update(|host, _| {
        let result = host.land_pending_set();
        complete_set_photo(host, result);
    });
    h.settle();
    assert_eq!(avatar_src(&h), Some(chosen_photo().data_url));
    assert!(node_by_key_any(&h, "avatar-photo").is_some(), "the canonical photo is drawn over the face");
    assert_eq!(h.state().invalidations, 1);
    assert!(h.state().toasts.is_empty());
}

/// ts: Remove photo removes the Bot's photo and the avatar falls back to its face
#[test]
fn remove_photo_removes_the_bots_photo_and_the_avatar_falls_back_to_its_face() {
    let host = TestHost::new(Some(existing_photo()));
    let mut h = mount(host);
    assert_eq!(avatar_src(&h), Some(existing_photo().data_url));

    open_photo_menu(&mut h);
    click_role(&mut h, "button", "Remove photo");
    assert_eq!(h.state().remove_calls, vec!["bot-1".to_owned()]);
    assert_eq!(avatar_src(&h), Some(existing_photo().data_url), "the write has not settled yet");

    h.update(|host, _| {
        let result = host.land_pending_remove();
        complete_remove_photo(host, result);
    });
    h.settle();
    assert_eq!(avatar_src(&h), None);
    let removals: Vec<Vec<String>> = h.state().remove_calls.iter().map(|id| vec![id.clone()]).collect();
    assert_eq!(removals, vec![vec!["bot-1".to_owned()]]);
    assert_eq!(h.state().set_calls.len(), 0);
    assert!(node_by_key_any(&h, "avatar-photo").is_none(), "the photo is gone");
    assert!(node_by_key_any(&h, "bot-sprite").is_some(), "the avatar falls back to its face");
    assert_eq!(h.state().invalidations, 1);
}

/// ts: a file that is not a PNG or JPEG is refused before any write
#[test]
fn a_file_that_is_not_a_png_or_jpeg_is_refused_before_any_write() {
    let host = TestHost::new(Some(existing_photo()));
    let mut h = mount(host);
    assert_eq!(avatar_src(&h), Some(existing_photo().data_url));

    open_photo_menu(&mut h);
    click_role(&mut h, "button", "Choose photo");
    pick_file(&mut h, ChosenPhotoFile::new("planner.gif", "image/gif", b"gif".to_vec()));
    // The refusal is a toast and the handler returns before any read or write.
    h.advance(20.0);
    assert_eq!(h.state().set_calls.len(), 0);
    assert_eq!(avatar_src(&h), Some(existing_photo().data_url));
    assert_eq!(h.state().toasts, vec!["Choose a PNG or JPEG photo.".to_owned()]);
    assert!(!h.state().ui.photo_busy, "no write is in flight");
    assert!(h.state().pending_set.is_none());
}
