# Vendored: Cloudflare security-audit skill

- Source: https://github.com/cloudflare/security-audit-skill
- Commit: ff8913ca900023b4b50b7d0db54fb9c321d7d29f (17 December 2026)
- License: MIT, Copyright (c) 2025-2026 Cloudflare, Inc. (see `LICENSE`)
- Copied: `skills/security-audit/` → `security-audit/`, unchanged. `README.md` is the upstream README.

TermiRustin bundles this skill so that the AI Agents page (and `termirustin agent skill`) can
install it into the skills directory of a coding agent. To update: copy the upstream
`skills/security-audit/` over `security-audit/`, update the commit above and `COMMIT` in
`crates/termirustin-core/src/skills.rs`, and run `python3 scripts/third_party.py`.
