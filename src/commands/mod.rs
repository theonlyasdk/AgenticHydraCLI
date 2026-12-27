pub mod custom;

#[derive(Debug, Clone, Copy)]
pub struct SlashCommand {
    pub name: &'static str,
    pub description: &'static str,
    pub aliases: &'static [&'static str],
}

pub const SLASH_COMMANDS: &[SlashCommand] = &[
    SlashCommand {
        name: "/providers",
        description: "Configure API keys, base URLs & test connections",
        aliases: &["/keys", "/api"],
    },
    SlashCommand {
        name: "/import",
        description: "Import a Hydra mobile config JSON (keys, models, URLs)",
        aliases: &[],
    },
    SlashCommand {
        name: "/model",
        description: "Switch, live-test (/model test) & hide broken models",
        aliases: &["/models"],
    },
    SlashCommand {
        name: "/config",
        description: "Open settings (verbosity, mode, thinking, animations)",
        aliases: &["/settings"],
    },
    SlashCommand {
        name: "/verbosity",
        description: "Cycle high, medium, and low tool call verbosity",
        aliases: &["/v"],
    },
    SlashCommand {
        name: "/mode",
        description: "Cycle permission mode (ask / auto / turbo / plan)",
        aliases: &["/perm", "/permissions"],
    },
    SlashCommand {
        name: "/thinking",
        description: "Toggle reasoning / thinking blocks on or off",
        aliases: &[],
    },
    SlashCommand {
        name: "/clear",
        description: "Clear transcript and reset context meter",
        aliases: &["/new", "/reset"],
    },
    SlashCommand {
        name: "/compact",
        description: "Compact older turns via fast model (/compact fast for local)",
        aliases: &[],
    },
    SlashCommand {
        name: "/find",
        description: "Search transcript or jump to earlier prompts (Ctrl+F)",
        aliases: &["/search"],
    },
    SlashCommand {
        name: "/enhance",
        description: "Sharpen the draft prompt in the composer (Alt+E)",
        aliases: &["/polish"],
    },
    SlashCommand {
        name: "/plan",
        description: "Enter plan mode & build an approvable checklist",
        aliases: &[],
    },
    SlashCommand {
        name: "/commit",
        description: "Draft an agent-generated git commit & commit on Enter",
        aliases: &[],
    },
    SlashCommand {
        name: "/usage",
        description: "Show token totals, 7-day sparkline & model breakdown",
        aliases: &["/quota"],
    },
    SlashCommand {
        name: "/fork",
        description: "Clone conversation into a new session branch",
        aliases: &["/branch"],
    },
    SlashCommand {
        name: "/rewind",
        description: "Rewind history or fork from an earlier user prompt",
        aliases: &["/checkpoint"],
    },
    SlashCommand {
        name: "/mcp",
        description: "Inspect & probe configured stdio MCP servers",
        aliases: &[],
    },
    SlashCommand {
        name: "/verify",
        description: "Toggle auto-test/check loop after file edits",
        aliases: &[],
    },
    SlashCommand {
        name: "/export",
        description: "Export conversation as markdown, html, or json",
        aliases: &[],
    },
    SlashCommand {
        name: "/split",
        description: "Toggle docked side pane (diff / tasks / context / off)",
        aliases: &["/pane"],
    },
    SlashCommand {
        name: "/sessions",
        description: "Browse, search & resume saved conversations",
        aliases: &["/resume", "/history"],
    },
    SlashCommand {
        name: "/diff",
        description: "Review file edits this session & undo any change",
        aliases: &["/changes"],
    },
    SlashCommand {
        name: "/undo",
        description: "Revert the most recent file edit or creation",
        aliases: &["/revert"],
    },
    SlashCommand {
        name: "/tasks",
        description: "Inspect live & recent streaming shell commands",
        aliases: &["/jobs"],
    },
    SlashCommand {
        name: "/context",
        description: "Show token budget breakdown & prune tool outputs",
        aliases: &["/ctx"],
    },
    SlashCommand {
        name: "/btw",
        description: "Ask a quick side question without interrupting history",
        aliases: &["/side"],
    },
    SlashCommand {
        name: "/init",
        description: "Generate a starter HYDRA.md project memory file",
        aliases: &[],
    },
    SlashCommand {
        name: "/skills",
        description: "List & reload progressive .agents/skills/*/SKILL.md packs",
        aliases: &["/skill"],
    },
    SlashCommand {
        name: "/palette",
        description: "Open unified command palette (Ctrl+K)",
        aliases: &["/cmd"],
    },
    SlashCommand {
        name: "/cd",
        description: "Switch active workspace directory (with subfolder completion)",
        aliases: &["/cwd"],
    },
    SlashCommand {
        name: "/copy",
        description: "Copy last assistant reply or code block (/copy code [n])",
        aliases: &["/cp"],
    },
    SlashCommand {
        name: "/edit",
        description: "Load the last prompt into composer and rewind to edit",
        aliases: &[],
    },
    SlashCommand {
        name: "/trust",
        description: "Trust this workspace for .hydra/settings.toml hooks",
        aliases: &[],
    },
    SlashCommand {
        name: "/status",
        description: "Show provider, model, token totals & config path",
        aliases: &["/stats"],
    },
    SlashCommand {
        name: "/help",
        description: "Show shortcuts and quick command guide",
        aliases: &["/?"],
    },
    SlashCommand {
        name: "/exit",
        description: "Quit AgenticHydraCLI cleanly",
        aliases: &["/quit", "/q"],
    },
];

pub fn filter_commands(input: &str) -> Vec<&'static SlashCommand> {
    let trimmed = input.trim_start();
    if !trimmed.starts_with('/') {
        return Vec::new();
    }
    let query = trimmed
        .split_whitespace()
        .next()
        .unwrap_or("/")
        .to_lowercase();

    if query == "/" {
        return SLASH_COMMANDS.iter().collect();
    }

    let q_no_slash = query.trim_start_matches('/');
    let mut scored: Vec<(u8, usize, &'static SlashCommand)> = Vec::new();

    for (idx, cmd) in SLASH_COMMANDS.iter().enumerate() {
        let name_lower = cmd.name.to_lowercase();
        let name_no_slash = name_lower.trim_start_matches('/');
        if name_lower == query || cmd.aliases.iter().any(|a| *a == query) {
            scored.push((0, idx, cmd));
        } else if name_no_slash.starts_with(q_no_slash) {
            scored.push((1, idx, cmd));
        } else if cmd
            .aliases
            .iter()
            .any(|a| a.trim_start_matches('/').starts_with(q_no_slash))
        {
            scored.push((2, idx, cmd));
        } else if name_no_slash.contains(q_no_slash)
            || cmd.description.to_lowercase().contains(q_no_slash)
        {
            scored.push((3, idx, cmd));
        } else if is_subsequence(q_no_slash, name_no_slash) {
            scored.push((4, idx, cmd));
        }
    }

    scored.sort_by_key(|(rank, idx, _)| (*rank, *idx));
    scored.into_iter().map(|(_, _, c)| c).collect()
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut h_chars = haystack.chars();
    for ch in needle.chars() {
        if !h_chars.any(|hc| hc == ch) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_slash_returns_all_commands() {
        assert_eq!(filter_commands("/").len(), SLASH_COMMANDS.len());
    }

    #[test]
    fn prefix_ranks_before_description_match() {
        let matches = filter_commands("/mod");
        assert_eq!(matches[0].name, "/model");
        assert!(matches.iter().any(|c| c.name == "/mode"));
    }

    #[test]
    fn alias_matches_exact() {
        let matches = filter_commands("/keys");
        assert_eq!(matches[0].name, "/providers");
    }
}
