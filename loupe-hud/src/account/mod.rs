//! Secrets, claude.ai and usage (slice S6 of the parity checklist): the
//! secrets vault over the Keychain, the claude.ai usage service, its
//! payload, the claude.ai fetcher's decisions and the Arc cookie import.
//!
//! Sources, in helpers/LoupeHUD: Services/SecurityTool.swift
//! ([`security_tool`]), Services/SecretsVault.swift ([`secrets_vault`]),
//! Models/UsageModels.swift ([`usage_models`]), Services/ClaudeWebFetcher.swift
//! ([`claude_web`]) and Services/UsageService.swift ([`usage_service`] and
//! [`arc_cookie`]). The tests that pin the slice are HelpersTests'
//! SecurityToolTests, ported case for case in [`security_tool`].
//!
//! Each effect is behind a small trait with its real implementation where
//! it needs no macOS interface code: `/usr/bin/security` through
//! `std::process` ([`security_tool::SystemSecurity`]), Arc's DevTools port
//! through `std::net` ([`arc_cookie::DevTools`]) and the cache through
//! `std::fs`. Deferred to the panel, as AppKit: the hidden WKWebView that
//! fetches claude.ai ([`claude_web::WebPage`]'s real implementation) and the
//! 300 s poll timer with the published state.

pub mod arc_cookie;
pub mod claude_web;
pub mod secrets_vault;
pub mod security_tool;
pub mod usage_models;
pub mod usage_service;
