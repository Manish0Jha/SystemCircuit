# Contributing to SystemCircuit

Thank you for your interest in contributing to **SystemCircuit**! SystemCircuit is an Apache-2.0 licensed, Rust-first, deterministic causal observability platform with zero mandatory AI/LLM runtime dependencies.

All contributors are expected to follow our [Code of Conduct](CODE_OF_CONDUCT.md).

---

## How changes get in

- **Anyone** can open issues, start discussions, and open pull requests from a fork. You do not need write access to contribute.
- **`main` is protected.** Every change, including the maintainer's, lands through a pull request that passes the required CI checks and the DCO check. Force pushes and branch deletion are blocked.
- **CODEOWNERS** routes every pull request to the maintainer for review. Pull requests are squash-merged, so the PR title becomes the commit message: make it a clear Conventional Commit, such as `fix(analysis): ...`.
- **First-time contributors:** a maintainer approves the first CI run on your pull request before it starts. This is a GitHub safety setting, not a judgement on your change.
- **Releases** are cut only by the maintainer, from protected `v*` tags, and publishing waits for approval in the `release` environment.
- **Security issues** go through [private vulnerability reporting](SECURITY.md), never public issues.

## Developer Certificate of Origin

Contributions are accepted under the [Developer Certificate of Origin](https://developercertificate.org/) (DCO). By signing off a commit, you certify that you wrote it or otherwise have the right to submit it under the project's Apache-2.0 license. There is no CLA.

Sign off every commit by adding `-s`:

```bash
git commit -s -m "fix(analysis): handle detached children"
```

This adds a trailer with your name and email:

```text
Signed-off-by: Your Name <you@example.com>
```

The `DCO` check fails on any pull request with an unsigned commit. To fix existing commits on your branch:

```bash
git rebase --signoff origin/main
git push --force-with-lease
```

---

## Core Engineering Policies

1. **Zero AI/LLM Runtime Dependencies (`ADR-0006`)**: Core Rust crates, SDKs, CLI, server, and UI must remain 100% deterministic with zero AI, LLM, or ML inference runtime dependencies (enforced via `deny.toml`).
2. **Permissive Licenses Only (`ADR-0006`)**: All third-party dependencies must use approved permissive SPDX licenses (`Apache-2.0`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`, `Unlicense`, `MIT-0`, `BSL-1.0`, `CC0-1.0`). Copyleft dependencies are rejected in CI by `cargo-deny`.
3. **Memory Safety**: `#![forbid(unsafe_code)]` is enforced across the entire Rust workspace (`Cargo.toml`).
4. **Evidence & Epistemic Honesty**: Never hide warnings, sampling caveats, clock-skew flags, unexplained gaps, or ties in CLI, API, or UI outputs.
5. **ADR Requirement for Shared Contracts**: Any change to shared JSON schemas (`schemas/`), `crates/contracts`, graph semantics, clock/completeness rules, alignment contracts, or public CLI/HTTP v1 APIs **must** include or update an Architecture Decision Record in `docs/adr/`.

---

## Running Tests Locally

### 1. Rust Workspace (Core Engine, CLI, Server, Rust SDK)

Requires Rust `1.89+` (`rustfmt` and `clippy` components installed).

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Optional supply-chain check (requires `cargo-deny`):

```bash
cargo deny check advisories licenses bans sources
```

### 2. C# / .NET SDK & Reference App

Requires .NET 10 SDK.

```bash
dotnet build sdk/dotnet/SystemCircuit.Sdk.sln --configuration Release
dotnet test sdk/dotnet/SystemCircuit.Sdk.sln --configuration Release --no-build

dotnet build examples/synthetic-order-csharp --configuration Release
dotnet test examples/synthetic-order-csharp --configuration Release --no-build
```

### 3. TypeScript / Node.js SDK

Requires Node.js 22+.

```bash
cd sdk/node
npm install
npm test
```

### 4. Python SDK

Requires Python 3.12+.

```bash
cd sdk/python
PYTHONPATH=src python -m unittest discover -s tests -v
```

### 5. Go SDK

Requires Go 1.22+.

```bash
cd sdk/go
go test -v ./...
```

### 6. Java SDK

Requires JDK 17 (Temurin) and Maven.

```bash
cd sdk/java
mvn -B test
```

### 7. C++17 SDK

Requires CMake and a C++17 compiler.

```bash
cmake -S sdk/cpp -B sdk/cpp/build
cmake --build sdk/cpp/build
ctest --test-dir sdk/cpp/build --output-on-failure
```

### 8. Web Explorer UI

Requires Node.js 22+.

```bash
cd ui
npm ci
npm run build
```

---

## Pull Request Checklist

Before opening a pull request, please verify:

- [ ] Every commit is signed off (`git commit -s`), see [Developer Certificate of Origin](#developer-certificate-of-origin).
- [ ] Code is formatted and lint-clean (`cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` for Rust changes).
- [ ] All relevant unit and integration tests pass for the touched language(s)/crate(s).
- [ ] No `unsafe` code introduced in Rust crates.
- [ ] No AI/LLM runtime dependencies or non-permissive licenses added (`deny.toml` passes).
- [ ] Any shared contract, schema, or semantic change is documented in `docs/adr/` and checked against `schemas/`.
- [ ] Security invariants are preserved (path-traversal checks, PII redaction allowlist, loopback-only defaults, HTML/JS escaping).
- [ ] Unknowns, warnings, and caveats remain visible in all CLI, API, and UI outputs.
- [ ] Documentation (`README.md`, `docs/`, or SDK READMEs) is updated if user-facing behavior changed.

---

## Licensing

By contributing to SystemCircuit, you agree that your contributions will be licensed under the [Apache License, Version 2.0](LICENSE).
