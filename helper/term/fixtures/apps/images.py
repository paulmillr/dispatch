#!/usr/bin/env python3
"""Pi showing images: the bed's fake Messages API (helper/bed/fixtures/claude_fixture.py, unchanged) answering a
prompt that names a PNG file with a call of Pi's `read` tool on it (Pi shows an image a tool read inline, with kitty
graphics when the terminal is Ghostty: TERM_PROGRAM=ghostty, as Dispatch sets it); every other prompt as the bed answers.

Usage (inside apps.py's world): images.py BED serve --state STATE
                                images.py BED launch --state STATE --pi CLI IMAGE...   (IMAGE: copied into STATE/work)"""
import os, re, shutil, sys, uuid

bed = sys.argv.pop(1)
sys.path.insert(0, bed)
import claude_fixture, pi_fixture

answer = claude_fixture.response


def response(body):
    prompt, results = claude_fixture.prompt_and_result(body)
    name = re.search(r'\b[\w.-]+\.png\b', prompt)
    if name and not results and any(tool.get('name') == 'read' for tool in body.get('tools', [])):
        return {'id': 'msg_' + uuid.uuid4().hex, 'type': 'message', 'role': 'assistant', 'model': body['model'],
                'content': [{'type': 'text', 'text': 'I’ll read the image.'},
                            {'type': 'tool_use', 'id': 'toolu_' + uuid.uuid4().hex, 'name': 'read', 'input': {'path': name[0]}}],
                'stop_reason': 'tool_use', 'stop_sequence': None,
                'usage': {'input_tokens': 100, 'output_tokens': 80, 'cache_creation_input_tokens': 0, 'cache_read_input_tokens': 0}}
    return answer(body)


if sys.argv[1] == 'serve':
    claude_fixture.response = response
    claude_fixture.main()
else:
    state, pi, images = sys.argv[sys.argv.index('--state') + 1], sys.argv[sys.argv.index('--pi') + 1], sys.argv[sys.argv.index('--pi') + 2:]
    state = pi_fixture.Path(state).resolve()
    port = pi_fixture.json.loads((state / 'endpoint.json').read_text())['port']
    home = state / 'pi-home'
    pi_fixture.configure(state, port, home)
    for image in images:
        shutil.copy(image, state / 'work')
    argv = pi_fixture.command(pi)
    argv[argv.index('--tools') + 1] = 'read,bash'
    os.chdir(state / 'work')
    os.execvpe(pi, argv, {**pi_fixture.environment(state, port, home), 'TERM_PROGRAM': 'ghostty'})
