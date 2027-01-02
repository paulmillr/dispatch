#!/usr/bin/env python3
"""Chat under disturbance: the real agents, offline, while links end and helpers die (test/README.md, Chat torture test).

Each agent runs in a private tmux against its loopback model, so nothing is spent and nothing leaves this Mac. Two devices
send it numbered messages while helpers are killed or frozen and links end in the middle of a request; afterwards what the
model was asked is compared with what each device was told. Run it before a release, before taking a new agent version, and
after changing how Chat sends, queues or reconnects.
"""
import argparse
import collections
import concurrent.futures
import os
from pathlib import Path
import random
import re
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parent.parent
HELPER = ROOT / 'helper'
# Grok 2.0 (the unified build) is another program with the same tests: DISPATCH_TEST_GROK names it.
AGENTS = ('claude', 'codex', 'pi', 'agy', 'grok', 'grok-unified')
# What the plans do not reach. Codex takes input over a channel of its own, which must run it as its terminal would.
ALONE = {'claude': ('drain::queued_messages_go_after_the_connection_ended', 'drain::queued_messages_go_after_the_helper_was_killed',
                    'drain::queued_messages_go_while_the_chat_is_not_open', 'drain::a_stopped_queue_waits_for_the_user',
                    'torture::claude_subagents_show_their_task_and_tokens'),
         'codex': ('codex_takes_what_was_chosen_in_its_terminal', 'codex_stops_its_turn_and_stays',
                   'codex_sends_its_queue_with_nobody_connected'),
         'pi': ('pi_is_found_once_it_registers',),
         'grok': tuple('torture::grok::' + name for name in ('chat_does_what_the_terminal_can', 'messages_go_to_the_conversation_shown',
                                                             'an_installed_grok_is_found_past_its_first_question',
                                                             'a_plan_is_decided_in_chat', 'a_goal_is_paused_and_cleared_at_once',
                                                             'tokens_subagents_and_limits_are_known',
                                                             'a_steer_goes_where_groks_own_setting_puts_it',
                                                             'a_suggestion_in_the_prompt_holds_no_message_back',
                                                             'a_switch_of_modes_keeps_the_chat'))}
ALONE['grok-unified'] = ALONE['grok']


def build(env):
    """The process tests' binary, copied: a build meanwhile (another session's) must not replace a running one."""
    made = subprocess.run(['cargo', 'test', '--offline', '--test', 'process', '--no-run'], cwd=HELPER, env=env,
                          text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    found = re.findall(r'\((target/\S*process-[0-9a-f]+)\)', made.stdout)
    if made.returncode or not found:
        sys.exit(made.stdout[-4000:] + '\nThe test did not build')
    folder = Path(tempfile.mkdtemp(prefix='chat-torture-', dir=ROOT / 'build'))
    return shutil.copy2(HELPER / found[-1], folder / 'process')


def run(binary, name, env, limit):
    began = time.monotonic()
    try:
        done = subprocess.run([binary, name if '::' in name else f'torture::{name}', '--exact', '--ignored', '--nocapture'], cwd=HELPER / 'bin', env=env,
                              text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=limit)
        # A name that matches no test passes with none run.
        code, text = done.returncode if '1 passed' in done.stdout or done.returncode else 1, done.stdout
    except subprocess.TimeoutExpired as error:
        code, text = 1, (error.stdout or b'').decode(errors='replace') + f'\nstopped after {limit} s'
    return code, text, time.monotonic() - began


def record(args, results, fates, asked, failed):
    git = lambda *words: subprocess.run(['git', *words], cwd=ROOT, text=True, stdout=subprocess.PIPE).stdout.strip()
    lines = [f'## {time.strftime("%Y-%m-%d %H:%M")}: {len(results) - len(failed)} of {len(results)} passed', '',
             f'Commit {git("rev-parse", "--short", "HEAD")}{" with uncommitted changes" if git("status", "--porcelain") else ""}, '
             f'{args.rounds} messages in a plan, disturbed by: {args.only or "everything"}.', '',
             '| Agent | What became of its messages | Left to the user |', '| --- | --- | --- |']
    lines += [f'| {agent} | {", ".join(f"{fate} {count}" for fate, count in fates[agent].most_common())} | {asked[agent]} |' for agent in sorted(fates)]
    lines += ['', '| Run | Plan (seed) | Result | Took |', '| --- | --- | --- | --- |', *sorted(results), '', '']
    args.log.parent.mkdir(parents=True, exist_ok=True)
    with args.log.open('a') as file:
        file.write('\n'.join(lines))
    print('logged to', args.log, flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('agents', nargs='*', help='Of ' + ', '.join(AGENTS) + ' (default: all)')
    parser.add_argument('--seeds', type=int, default=3, help='Plans to run for each agent (default 3: about a minute in all)')
    parser.add_argument('--seed', type=int, action='append', help='Run this plan (repeatable): a failure names its own')
    parser.add_argument('--rounds', type=int, default=30, help='Messages in a plan (default 30)')
    parser.add_argument('--only', choices=['kill', 'leave', 'freeze', 'stall', 'none'], help='Disturb in this way only')
    parser.add_argument('--minimal', action='store_true', help='Run Grok in its minimal mode')
    parser.add_argument('--trace', action='store_true', help='Keep each device\'s view of the chat in the logs')
    parser.add_argument('--log', type=Path, metavar='FILE', help='Append the results to this file: commit, plans, what became of the messages')
    parser.add_argument('--jobs', type=int, default=8, help='Runs at once (default 8)')
    args = parser.parse_args()
    if unknown := set(args.agents) - set(AGENTS):
        parser.error('unknown agent: ' + ', '.join(sorted(unknown)))
    tools = ROOT / 'build/test-tools/bin'
    if missing := [name for name in (*(args.agents or AGENTS), 'tmux') if not (tools / name).exists()]:
        parser.error('not installed: ' + ', '.join(missing) + ' (python3 scripts/setup-test-tools.py)')
    env = dict(os.environ, PATH=str(ROOT / 'build/rust/bin') + os.pathsep + os.environ['PATH'], CARGO_HOME=str(ROOT / 'build/cargo'),
               # The devices' helpers start the queue drainer, as shipped ones do.
               DISPATCH_QUEUE_DRAIN='1')
    env.pop('TMUX', None)
    binary = Path(build(env))
    # As helper/.cargo/config.toml sets them: a short root, since a socket's path is at most 104 bytes.
    Path('/tmp/dt-cargo').mkdir(exist_ok=True)
    env.update(TMPDIR='/tmp/dt-cargo', DISPATCH_TEST_ROOT='/tmp/dt-cargo', SHELL='/bin/sh', DISPATCH_TORTURE_ROUNDS=str(args.rounds))
    if args.minimal:
        env['DISPATCH_TEST_SCREEN'] = 'minimal'
    if args.only == 'none':
        env['DISPATCH_TORTURE_CALM'] = '1'
    elif args.only:
        env['DISPATCH_TORTURE_ONLY'] = args.only
    if args.trace:
        env['DISPATCH_TORTURE_TRACE'] = '1'
    seeds = args.seed or random.sample(range(1, 1_000_000), args.seeds)
    print('seeds', *seeds, flush=True)
    jobs = [(agent, seed, 'torture_' + agent.removesuffix('-unified')) for seed in seeds for agent in args.agents or AGENTS]
    jobs += [(agent, None, name) for agent in args.agents or AGENTS for name in ALONE.get(agent, ())]
    logs = binary.parent
    failed, asked = [], collections.Counter()
    results, fates = [], collections.defaultdict(collections.Counter)
    with concurrent.futures.ThreadPoolExecutor(max(1, args.jobs)) as pool:
        running = {pool.submit(run, binary, name, dict(env, DISPATCH_TORTURE_SEED=str(seed or 1), DISPATCH_TEST_GROK=agent), 120 + 10 * args.rounds): (agent, seed, name)
                   for agent, seed, name in jobs}
        for future in concurrent.futures.as_completed(running):
            agent, seed, name = running[future]
            code, text, seconds = future.result()
            name = name.replace('grok', agent, 1) if agent == 'grok-unified' else name
            log = logs / f'{name}-{seed or 0}.log'
            log.write_text(text)
            results.append(f'| {name} | {seed or ""} | {"FAILED" if code else "passed"} | {seconds:.0f} s |')
            for fate, count in re.findall(r'(?m)^TORTURE \S+ \S+ message (\S+) (\d+)$', text):
                fates[agent][fate] += int(count)
            asked[agent] += int(''.join(re.findall(r'asked_the_user (\d+)', text)[-1:]) or 0)
            print('FAILED' if code else 'ok    ', name, '' if seed is None else f'seed {seed}', f'{seconds:.0f}s', flush=True)
            for line in re.findall(r'(?m)^TORTURE \S+ \S+ ((?:asked about|left \d+ in the prompt).*)$', text):
                print('         ', line, flush=True)
            if code:
                failed.append((agent, seed, log))
                print(text[-3000:], flush=True)
    print('messages nobody could account for, left to the user:', ', '.join(f'{a} {n}' for a, n in sorted(asked.items())))
    if args.log:
        record(args, results, fates, asked, failed)
    if not failed:
        shutil.rmtree(logs)
        return print('OK')
    for agent, seed, log in failed:
        print(f'{log}' + ('' if seed is None else f'\n  again: python3 test/chat-torture.py {agent} --seed {seed} --rounds {args.rounds} --trace'))
    sys.exit('FAILED')


if __name__ == '__main__':
    main()
