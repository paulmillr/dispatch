#!/usr/bin/env python3
"""iOS-only reply inputs for the real Claude Code process and shared Messages fixture."""
import json
from pathlib import Path
import sys

import claude_fixture


original = claude_fixture.response
original_events = claude_fixture.events
configuration = Path(sys.argv[sys.argv.index('--state') + 1]) / 'reply.json'


class PagingReply(dict):
    """The synthetic long reply used to cross a transcript block in one test."""


def response(body):
    message = original(body)
    rule = json.loads(configuration.read_text()) if configuration.exists() else {}
    prompt, _ = claude_fixture.prompt_and_result(body)
    if rule.get('prompt') == claude_fixture.unpasted(prompt):
        for block in message['content']:
            if block['type'] == 'text' and 'text' in rule:
                block['text'] = rule['text']
                if len(block['text']) >= 16 * 1024:
                    message = PagingReply(message)
            if block['type'] == 'thinking' and 'thinking' in rule:
                block['thinking'] = rule['thinking']
    return message


def events(message):
    if isinstance(message, PagingReply):
        return original_events(message, text_chunk=256)
    return original_events(message)


claude_fixture.response = response
claude_fixture.events = events
claude_fixture.main()
