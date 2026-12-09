# 0002. One library per layer

- Status: accepted
- Date: 2026-12-09

## Context

retax will have a parser, a loader, console libraries and graphics code. Only the parts that call Windows need unsafe code, and the PE parser reads untrusted files.

## Decision

Each layer is its own crate, created when it is first needed. A crate that makes no OS calls, such as `retax-pe`, carries `#![forbid(unsafe_code)]`. Rejected: one crate for everything, because the compiler would then not enforce the boundary between safe and Windows-facing code.

## Consequences

Unsafe code stays in the crates that need it, and each layer can be tested on its own. Types that two layers share need a home, and moving code between layers costs more than moving it between modules.
