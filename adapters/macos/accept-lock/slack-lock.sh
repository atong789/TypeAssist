#!/bin/bash
# The same real-box lock, driven on SLACK (caret-blind Electron, accessibility tree off).
# Needs Slack running and, when it says so, a new EMPTY message box focused in your OWN
# self-DM (typing sends a "typing..." indicator to everyone in a shared channel, and Slack
# syncs unsent drafts). Never presses Return. Same flags as claude-lock.sh.
here="$(cd "$(dirname "$0")" && pwd)"
CLAUDE_BUNDLE_ID=com.tinyspeck.slackmacgap exec "$here/claude-lock.sh" "$@"
