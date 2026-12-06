#!/bin/sh
# Forces classic (always-visible) scrollbars on macOS regardless of the host's
# System Settings. Playwright rejects non-flag tokens like "Always" in `args`,
# so reference-shots launches Chromium through this wrapper with the Cocoa
# NSUserDefaults pair before Chromium's own flags.
exec "$AIDEN_CHROMIUM_EXECUTABLE" -AppleShowScrollBars Always "$@"
