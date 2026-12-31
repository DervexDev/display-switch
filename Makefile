# The same executable opens the GUI or runs the background watcher.
APP := target/release/Display Switch.app
FEATURES ?=
.PHONY: macos check
macos:
	cargo build --locked --release $(FEATURES)
	mkdir -p "$(APP)/Contents/MacOS" "$(APP)/Contents/Resources"
	install -m 755 target/release/display-switch "$(APP)/Contents/MacOS/display-switch"
	cp assets/Info.plist "$(APP)/Contents/Info.plist"
	cp assets/AppIcon.icns "$(APP)/Contents/Resources/AppIcon.icns"
	plutil -lint "$(APP)/Contents/Info.plist"
	codesign --force --sign - "$(APP)"
	codesign --verify --strict "$(APP)"

check:
	cargo fmt --check
	cargo clippy --locked --all-targets -- -D warnings
	cargo test --locked
