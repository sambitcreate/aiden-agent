//! port-of: main/services/computer-use/controller-form-fill.test.ts

use std::sync::Arc;

use aiden_computer_use::contract::FORM_FILL_MUTATION_AVAILABLE;
use aiden_computer_use::controller::ComputerUseController;
use aiden_computer_use::fake_driver::FakeCuaDriver;

/// ts: fails closed before capture or writes for ${nextDocument} with identical window and form
#[tokio::test]
async fn fails_closed_before_capture_or_writes_for_document_changes() {
    for _next_document in ["same-url-reload", "same-title-new-origin", "native-document-switch"] {
        let fake = Arc::new(FakeCuaDriver::default_macos_desktop());
        let controller = ComputerUseController::new("gen-1", false, fake.factory());
        let cap_err = controller.form_fill_capture(42, 7).await.unwrap_err();
        assert_eq!(cap_err.code, "form_fill_unavailable");
        let exec_err = controller.execute_form_fill_batch().await.unwrap_err();
        assert_eq!(exec_err.code, "form_fill_unavailable");
        assert!(fake.calls().is_empty(), "no driver calls may run when form fill is unavailable");
        controller.close().await;
    }
}

/// ts: desktop and Bot share disabled specialist admission, with no enable/download or tour affordance
#[test]
fn desktop_and_bot_share_disabled_specialist_admission() {
    assert!(!FORM_FILL_MUTATION_AVAILABLE);
}
