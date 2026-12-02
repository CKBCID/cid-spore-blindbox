# Derive TOP from this file, not from CURDIR. `make -C contracts/...`
# includes this Makefile, and CURDIR is then the contract directory.
_root_makefile := $(abspath $(lastword $(MAKEFILE_LIST)))
TOP := $(patsubst %/,%,$(dir $(_root_makefile)))
CLANG := $(shell $(TOP)/contracts/cid_spore_blindbox_process/scripts/find_clang)
CUSTOM_RUSTFLAGS := -C debug-assertions=yes
FULL_RUSTFLAGS := -C target-feature=+zba,+zbb,+zbc,+zbs -C passes=lower-atomic $(CUSTOM_RUSTFLAGS)
MODE := release
BUILD_DIR := build/release
BINARIES := cid_spore_blindbox_process
CARGO_TARGET_DIR ?= $(TOP)/target

export CARGO_TARGET_DIR

ifeq (release,$(MODE))
	MODE_ARGS := --release
endif

.PHONY: default prepare build test test-host fmt clippy

default: test-host

prepare:
	rustup target add riscv64imac-unknown-none-elf

build:
	RUSTFLAGS="$(FULL_RUSTFLAGS)" TARGET_CC="$(CLANG)" 		cargo build -p cid_spore_blindbox_process --target=riscv64imac-unknown-none-elf $(MODE_ARGS)
	@set -eu; 	mkdir -p "$(TOP)/$(BUILD_DIR)"; 	for binary in $(BINARIES); do 		cp "$(CARGO_TARGET_DIR)/riscv64imac-unknown-none-elf/$(MODE)/$$binary" "$(TOP)/$(BUILD_DIR)/"; 		echo "copied $$binary -> $(TOP)/$(BUILD_DIR)/"; 	done

test-host:
	cargo test --locked --workspace --exclude cid_spore_blindbox_process

# Builds the RISC-V guest, then runs ignored ELF tests and the FakeRpc VM tests.
test: build
	cargo test --locked --workspace --exclude cid_spore_blindbox_process --exclude cid-spore-blindbox-tests
	cargo test --locked -p cid-spore-blindbox-tests --features vm -- --include-ignored

fmt:
	cargo fmt --all -- --check

clippy:
	cargo clippy --locked --workspace --exclude cid_spore_blindbox_process --all-targets -- -D warnings
