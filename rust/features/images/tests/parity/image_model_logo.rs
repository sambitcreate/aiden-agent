//! port-of: renderer/components/image-model-logo.test.tsx

use aiden_create_images::port::ImageModelOption;
use aiden_create_images::schema::{ImageModelRef, WorkflowNodeData};
use aiden_feature_images::host::ImagesRoute;
use aiden_feature_images::views::marks::{ImageMark, image_provider_mark, option_mark};
use aiden_feature_images::views::nodes::model_key;
use pretty_assertions::assert_eq;

use crate::fake::{Fake, H, mount, text_in};
use crate::support::model_option;

fn option(provider: &str, model: &str, label: &str, maker: Option<&str>) -> ImageModelOption {
    ImageModelOption { provider: provider.to_owned(), maker: maker.map(str::to_owned), ..model_option(model, label) }
}

/// The bundled mark's slug, or the initial shown without one.
fn shown(mark: &ImageMark) -> Result<&'static str, &str> {
    match mark {
        ImageMark::Logo(logo) => Ok(logo.slug),
        ImageMark::Initial(initial) => Err(initial),
    }
}

/// The model picker of a node that uses `option`.
fn picker(option: ImageModelOption) -> H {
    let mut fake = Fake::new();
    let model = ImageModelRef { provider: option.provider.clone(), id: option.model.clone() };
    fake.doc.nodes[1].data = WorkflowNodeData::GenerateImage { model: Some(model), count: 1 };
    fake.models = vec![option];
    mount(fake, ImagesRoute::Workflow("wf".to_owned()))
}

/// ts: a known maker renders its mono mask mark, hidden from assistive tech
#[test]
fn a_known_maker_renders_its_mark() {
    let flux = option("replicate", "black-forest-labs/flux-2-pro", "FLUX.2 Pro", None);
    let mark = option_mark(&flux);
    assert_eq!(shown(&mark), Ok("black-forest-labs"));
    let ImageMark::Logo(logo) = mark else { return };
    assert!(!logo.multicolor, "it is painted in the text color");

    let h = picker(flux);
    let painted = h.by_key(&format!("{}-logo-black-forest-labs", model_key("g"))).expect("the mark is drawn");
    assert_eq!(painted.info.text, None);
    assert_eq!(painted.name(), None, "the name beside it says the same");
}

/// ts: an explicit maker wins over inference and can reuse a chat-provider mark
#[test]
fn a_stated_maker_wins() {
    let odd = option("fal", "fal-ai/flux/dev", "Odd entry", Some("openai"));
    assert_eq!(shown(&option_mark(&odd)), Ok("openai"));
}

/// ts: an unknown maker falls back to the model name's initial
#[test]
fn an_unknown_maker_shows_the_initial() {
    let hidream = option("replicate", "someone/hidream-i1", "hidream i1", None);
    assert_eq!(shown(&option_mark(&hidream)), Err("H"));
    let h = picker(hidream);
    assert_eq!(text_in(&h, &format!("{}-logo-initial", model_key("g"))), "H");

    let unmapped = option("fal", "x/y", "Yonder", Some("not-a-maker"));
    assert_eq!(shown(&option_mark(&unmapped)), Err("Y"));
}

/// ts: every image provider resolves to a bundled mark
#[test]
fn every_image_provider_has_a_mark() {
    for id in ["openrouter", "replicate", "fal"] {
        assert_eq!(shown(&image_provider_mark(id, id)), Ok(id));
    }
}
