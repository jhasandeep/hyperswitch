# = Parameters
# Override envars using -e

#
# = Common
#

# Checks two given strings for equality.
eq = $(if $(or $(1),$(2)),$(and $(findstring $(1),$(2)),\
                                $(findstring $(2),$(1))),1)


ROOT_DIR_WITH_SLASH := $(dir $(realpath $(lastword $(MAKEFILE_LIST))))
ROOT_DIR := $(realpath $(ROOT_DIR_WITH_SLASH))

#
# = Targets
#

.PHONY : \
	doc \
	fmt \
	clippy \
	test \
	audit \
	git.sync \
	build \
	push \
	shell \
	run \
	start \
	stop \
	rm \
	release


# Check a local package and all of its dependencies for errors
# 
# Usage :
#	make check
check:
	cargo check


# Compile application for running on local machine
#
# Usage :
#	make build
build :
	cargo build

# Generate crates documentation from Rust sources.
#
# Usage :
#	make doc [private=(yes|no)] [open=(yes|no)] [clean=(no|yes)]

doc :
ifeq ($(clean),yes)
	@rm -rf target/doc/
endif
	cargo doc --all-features --package router \
		$(if $(call eq,$(private),no),,--document-private-items) \
		$(if $(call eq,$(open),no),,--open)

# Format Rust sources with rustfmt.
#
# Usage :
#	make fmt [dry_run=(no|yes)]

fmt :
	cargo +nightly fmt --all $(if $(call eq,$(dry_run),yes),-- --check,)

# Lint Rust sources with Clippy.
#
# Usage :
#	make clippy

clippy :
	cargo clippy --all-features --all-targets -- -D warnings

# Build the DSL crate as a WebAssembly JS library
#
# Usage :
# 	make euclid-wasm

euclid-wasm:
	wasm-pack build --target web --out-dir $(ROOT_DIR)/wasm --out-name euclid $(ROOT_DIR)/crates/euclid_wasm  -- --features dummy_connector,v1

# Build the payment_link crate as a WebAssembly JS library
#
# Usage :
# 	make payment-link-wasm

payment-link-wasm:
	wasm-pack build --target web --out-dir $(ROOT_DIR)/wasm/payment_link --out-name payment_link $(ROOT_DIR)/crates/payment_link -- --no-default-features --features v1,wasm

# Run Rust tests of project.
#
# Usage :
#	make test

test :
	cargo test --all-features


# Next-generation test runner for Rust.
# cargo nextest ignores the doctests at the moment. So if you are using it locally you also have to run `cargo test --doc`.
# Usage:
# 	make nextest

nextest:
	cargo nextest run

# Run format clippy test and tests.
#
# Usage :
#	make precommit

precommit : fmt clippy test


hack:
	cargo hack check --workspace --each-feature --all-targets --exclude-features 'v2 payment_v2'


#
# = Cost-aware routing (see COST_ROUTING.md)
#

COST_COMPOSE := docker compose -f docker-compose.yml -f docker-compose.cost-routing.yml
COST_SERVICES := pg redis-standalone migration_runner superposition superposition-init hyperswitch-server

.PHONY : cost-routing-test demo demo-build demo-down

# Unit + behaviour tests for the routing logic. Needs only a Rust toolchain, no Docker.
cost-routing-test:
	cargo test -p cost_routing

# Start the stack with the prebuilt fork image and send demo payments.
demo:
	$(COST_COMPOSE) up -d $(COST_SERVICES)
	./scripts/cost_routing_demo.sh

# Same as `demo`, but build the router image from this checkout first (slow: 30+ min cold).
demo-build:
	docker build -t hyperswitch-router:cost-routing --build-arg EXTRA_FEATURES="--features common_default,redis-rs" --build-arg CARGO_BUILD_PROFILE=release-fast .
	COST_ROUTING_IMAGE=hyperswitch-router:cost-routing COST_ROUTING_PULL_POLICY=never $(MAKE) demo

demo-down:
	$(COST_COMPOSE) down -v
