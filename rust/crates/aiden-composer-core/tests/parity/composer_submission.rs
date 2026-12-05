//! port-of: renderer/lib/composer-submission.test.ts

use aiden_composer_core::submission::{SubmissionState, composer_submission_allowed};

/// ts: composer send admission blocks the file-read race
#[test]
fn composer_send_admission_blocks_the_file_read_race() {
    let ready = SubmissionState { ready: true, ..SubmissionState::default() };
    assert!(composer_submission_allowed(ready));
    assert!(!composer_submission_allowed(SubmissionState { attaching: true, ..ready }));
}
