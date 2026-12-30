# Better secrets management

We shouldn't accidentally print tokens / keys into LLM conversations.

This happened on 2026-12-30: an agent looking for the Pi's hostname ran `cat ~/.config/n1/*`, which holds both `config.toml` and every app's secrets in plain text.
