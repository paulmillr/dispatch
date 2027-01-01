#!/usr/bin/env python3
"""claude_fixture.py with a subagent: a prompt with `subagent` has one read a file, then write a long report.

A script of its own because the recordings of the Linux tests hold claude_fixture.py as it was copied to the host.
"""
import uuid

import claude_fixture

TASK = 'FIXTURE_SUBAGENT_TASK: look around and give a long report'
answer = claude_fixture.response


def response(body):
    prompt, results = claude_fixture.prompt_and_result(body)
    tools = {tool.get('name') for tool in body.get('tools', [])}
    call = None
    if not results and TASK in prompt and 'Read' in tools:
        # A first model call, whose tokens the subagent's transcript then has, before the report.
        call = ('Read', {'file_path': 'fixture-notes.txt'})
    elif not results and TASK not in prompt and 'subagent' in prompt.lower():
        name = next((name for name in ('Agent', 'Task') if name in tools), None)
        call = name and (name, {'description': 'Look around the harbour', 'prompt': TASK, 'subagent_type': 'general-purpose'})
    message = answer(body)
    if call:
        message['content'] = [{'type': 'tool_use', 'id': 'toolu_' + uuid.uuid4().hex, 'name': call[0], 'input': call[1]}]
        message['stop_reason'] = 'tool_use'
    return message


claude_fixture.response = response

if __name__ == '__main__':
    claude_fixture.main()
