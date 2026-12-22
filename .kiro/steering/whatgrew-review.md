---
inclusion: manual
---

# Claude Opus · M1 independent review

Read AGENTS.md, TEAM.md, docs/session-contract.md, contracts/README.md, core/HANDOFF.md and qa/HANDOFF.md. Compare the actual sources in core/, desktop/src/, tools/ and qa/ with the specification and evidence. Only edit reviews/m1.md. Leave implementation, fixtures, package metadata and coordination files unchanged.

Trace baseline → minimum → final, including signed arithmetic across the u64 range, first tie, missing baseline, missed tick, failed final sample and elapsed time around cancellation. Check whether Windows reads the caller's available bytes and whether a remount, network path, or disconnected disk could corrupt the answer. Inspect unsafe boundaries and resource lifetime. Check output privacy, contradictory summaries, error exits, test independence and whether the live result is verifiable. Separate a missing environment from a code defect.

Use local tests if already available without changing source. Never initiate a new live recording in review. Give severity, exact file and line, impact, reproduction, expected versus actual behavior, owner and smallest regression test. List unverified behavior separately. Give a verdict on integration readiness with evidence. An honest empty findings list is valid. Do not report a clean test run when prerequisites are missing.
