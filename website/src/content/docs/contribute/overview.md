---
title: Overview
description: Ways to contribute to SystemCircuit, the areas that most need help, and the fork, branch, and pull request workflow.
---

SystemCircuit is an Apache-2.0 project and welcomes contributions of all sizes. This page explains where help is most useful and how a change gets from your fork into `main`.

Everyone taking part is expected to follow the [Code of Conduct](https://github.com/Manish0Jha/SystemCircuit/blob/main/CODE_OF_CONDUCT.md), which is adapted from the Contributor Covenant 2.1.

## Ways to contribute

- **Report issues.** Bugs, confusing output, wrong docs, or a trace that SystemCircuit handles badly. Include the command you ran, the `sc version` output, and a minimal trace if you can share one. Remove anything sensitive first.
- **Improve the docs.** Fix errors, add missing steps, or clarify a concept. See [documentation](/SystemCircuit/contribute/documentation/).
- **Add or improve vendor adapters.** Importers live in `crates/ingest/src/adapters/`. A new format needs an adapter, a synthetic fixture under `fixtures/synthetic/vendors/`, and tests. There is no Jaeger- or Zipkin-specific importer yet.
- **Work on cloud backends.** Object storage is in `crates/store`; event buses, the worker, and auth are in `crates/server`.
- **Improve the SDKs.** Helper SDKs live in `crates/sdk` (Rust) and `sdk/` (.NET, Node, Python, Go, Java, C++).
- **Add tests and fuzzing.** See [testing](/SystemCircuit/contribute/testing/).

:::caution
Do not report security vulnerabilities in public issues. Follow [SECURITY.md](https://github.com/Manish0Jha/SystemCircuit/blob/main/SECURITY.md) and use GitHub private vulnerability reporting.
:::

## Good first contributions: test what is untested

Several parts of SystemCircuit are implemented but have never run against the real service. Running them and reporting what happens, even if nothing breaks, is valuable:

- Cloud object storage against real AWS S3, Azure Blob, and Google Cloud Storage (so far verified only against LocalStack, Azurite, and fake-gcs-server).
- Event buses against real SQS, Pub/Sub, Confluent or MSK Kafka, and NATS.
- Azure Event Hubs with TLS and SASL against a real namespace (the code path is only verified against Redpanda over plaintext).
- Event Grid Entra ID tokens and Pub/Sub Workload Identity (metadata-server) tokens.
- A Helm install on a real cluster, `kind` or managed (the chart passes `helm lint` and `helm template` only).
- The Go, Java, and C++ SDKs on your own machine (so far tested in CI only).
- The OpenTelemetry Collector config in `deploy/otel-collector/`, whose 100k RPS figure is an untested design target.

Write down exactly what you ran and the result, and open an issue or a pull request that updates the status docs. See [status](/SystemCircuit/operate/status/) for the current list.

## Engineering policies

These come from [CONTRIBUTING.md](https://github.com/Manish0Jha/SystemCircuit/blob/main/CONTRIBUTING.md) and are checked in review and CI:

1. **No AI, LLM, or ML runtime dependencies** in the Rust crates, SDKs, CLI, server, or UI. `deny.toml` bans known crates.
2. **Permissive licenses only** for dependencies. `cargo deny` rejects copyleft licenses. See [governance](/SystemCircuit/contribute/governance/).
3. **No unsafe code.** The workspace sets `#![forbid(unsafe_code)]`.
4. **Keep caveats visible.** Never hide warnings, sampling caveats, clock-skew flags, unexplained gaps, or ties in CLI, API, or UI output.
5. **ADRs for shared contracts.** Any change to `schemas/`, `crates/contracts`, graph semantics, clock and completeness rules, alignment contracts, or the public CLI or HTTP v1 API needs a new or updated decision record in `docs/adr/`.

## Workflow

1. **Fork** the repository on GitHub and clone your fork. See [development setup](/SystemCircuit/contribute/development-setup/).
2. **Create a branch** from `main`, for example `fix/compare-unmatched-warning`.
3. **Make the change** with tests. Keep each pull request focused on one thing.
4. **Run the checks** for the parts you touched. For Rust changes, at least:

   ```bash
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```

5. **Sign off every commit** with `git commit -s`. Contributions are accepted under the [Developer Certificate of Origin](https://developercertificate.org/), and a `DCO` check fails on unsigned commits. To fix a branch: `git rebase --signoff origin/main`, then `git push --force-with-lease`.
6. **Open a pull request** against `main`. CI runs on pull requests to `main` and on pushes to `main` and `feat/**` branches. If this is your first contribution, a maintainer approves the first CI run before it starts. See [testing](/SystemCircuit/contribute/testing/) for every job.
7. **Respond to review.** Every pull request is routed to the maintainer (`CODEOWNERS`). Merging needs the required CI checks and the DCO check to pass. Pull requests are squash-merged, so write the title as a clear Conventional Commit, such as `fix(analysis): ...`.

## Who can do what

| Who | Can |
| :--- | :--- |
| Anyone | Open issues and discussions, fork, and open pull requests |
| Triage role | Label, assign, and close issues and pull requests (no code access) |
| Maintainer | Merge pull requests, cut releases from protected `v*` tags, and change settings |

`main` is protected: no direct pushes, no force pushes, and no merges without passing checks. Report security issues privately through [GitHub security advisories](https://github.com/Manish0Jha/SystemCircuit/security/advisories/new), never in a public issue.

## Pull request checklist

Before you open a pull request, check that:

- Every commit is signed off (`git commit -s`).
- Rust code is formatted and passes clippy with `-D warnings`.
- Tests pass for every language or crate you touched.
- No `unsafe` code was added.
- No AI or LLM runtime dependencies or non-permissive licenses were added (`cargo deny` passes).
- Any shared contract, schema, or semantic change has an ADR in `docs/adr/` and matches `schemas/`.
- Security invariants still hold: path-traversal checks, the redaction allowlist, loopback-only defaults, and HTML and JavaScript escaping.
- Warnings and caveats are still visible in CLI, API, and UI output.
- User-facing behaviour changes are reflected in the docs (`README.md`, `docs/`, SDK READMEs, or this website).

## License of contributions

By contributing, you agree that your contributions are licensed under the [Apache License, Version 2.0](https://github.com/Manish0Jha/SystemCircuit/blob/main/LICENSE).
