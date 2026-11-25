name := 'wmde-archiver'
appid := 'fun.wmde.Archiver'

rootdir := ''
prefix := '/usr'
cargo-target-dir := env('CARGO_TARGET_DIR', 'target')

base-dir := absolute_path(clean(rootdir / prefix))
bin-dst := base-dir / 'bin' / name
data-dir := base-dir / 'share'

desktop-dst := data-dir / 'applications'
icons-src := 'res/icons/hicolor'
icons-dst := data-dir / 'icons/hicolor'

# Default recipe which runs `just build-release`
[private]
default: build-release

# Compiles with debug profile
build-debug *args:
    cargo build {{args}}

# Compiles with release profile
build-release *args: (build-debug '--release' args)

# Runs `cargo clean`
clean:
    cargo clean

# Runs a clippy check
check *args:
    cargo clippy --all-features {{args}} -- -W clippy::pedantic

# Runs a clippy check with JSON message format
check-json: (check '--message-format=json')

# Runs the test suite
test *args:
    cargo test {{args}}

# Installs files: the binary, every desktop entry under res/ and every icon of them
install:
    install -Dm0755 {{ cargo-target-dir / 'release' / name }} {{bin-dst}}
    for entry in res/*.desktop; do \
        install -Dm0644 "$entry" "{{desktop-dst}}/$(basename "$entry")"; \
    done
    for icon in {{icons-src}}/*/apps/*.svg; do \
        install -Dm0644 "$icon" "{{icons-dst}}/${icon#{{icons-src}}/}"; \
    done
