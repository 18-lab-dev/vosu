---
type: Documentation Index
title: "vosu documentation"
description: "Reviewed Markdown documentation, architecture, operations, and performance evidence."
---

# vosu documentation

Set up a checkout with [CONTRIBUTING.md](../CONTRIBUTING.md), then start with the [quickstart](quickstart.md). Update affected documentation in the implementation PR and retain dated evidence rather than rewriting it as current verification.

## User documentation

Commands, settings, routes and user-visible behavior are described here, not in the [README](../README.md).

- [Install, update and remove](install.md)
- [Configuration, files and command line](configuration.md)
- [Overlays](overlays/using.md)
- [Tools and plugins](tools/using.md)
- [Migrating from 1.x to 2.0](migration/2.0.md) and [coming from tosu](migration/from-tosu.md)
- [API v1](v2/api-v1.md) and [HTTP and WebSocket routes](v2/http-api.md)
- [API keys](v2/api-keys.md) and [native overlay brokers](v2/native-brokers.md)

## Current contracts

- [Feature map: user-facing names, owners, and checks](features.md)
- [Architecture and source ownership](architecture/index.md)
- [Decision records](decisions/index.md)
- [Create a tool: from empty folder to published catalog](tools/create-a-tool.md)
- [Tool protocol (2.0)](tools/protocol.md)
- [Tool authoring and testing reference](tools/authoring.md)
- [18-LAB design system for tool UIs](tools/design.md)
- [Native plugin authoring](plugins/authoring.md)
- [Overlay authoring](overlays/authoring.md)
- [vosu branding: mark, lockup, files and rendering](branding.md)
- [Runtime, configuration, and compatibility workflows](workflows/index.md)
- [Operations and release runbook](operations/runbook.md)
- [Testing and verification](testing/verification.md)
- [Benchmark methods, measurements, and limitations](testing/benchmarks.md)
- [Precise input validation](testing/input-validation.md)
- [Source-provenance audit](provenance-audit.md)
- [Privacy policy](../PRIVACY.md), [security and installation disclosure](security.md), [security policy](../SECURITY.md), and [code signing policy](../CODE_SIGNING_POLICY.md)

## Historical evidence

- [Linux process-event experiment](linux-process-events-experiment.md): dated polling, CN_PROC, and eBPF measurements and lifecycle checks.
- [Verification history](testing/verification-history.md): dated release gates, native runs, and live-parity captures.
