#!/usr/bin/env python3
"""Real-shell audit using production Swift/Rust startup generators.

macOS: python3 test/shell-config-audit.py -v
Optional: AUDIT_FISH=/path/to/fish AUDIT_BASH=/path/to/bash RUSTC=/path/to/rustc
The S1-S6 findings of the audit are ordinary regressions now; AUDIT_STRICT=1 is kept for
any case marked known_bug later.
No app, SSH server, agent CLI, user configuration, or package installation needed.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
RESOURCES = ROOT / 'Vendor/Term/Resources/ghostty'
FISH = os.environ.get('AUDIT_FISH') or shutil.which('fish')
BASH = os.environ.get('AUDIT_BASH') or '/opt/homebrew/bin/bash'
known_bug = (lambda test: test) if os.environ.get('AUDIT_STRICT') else unittest.expectedFailure


def run(args, **kwargs):
    return subprocess.run([str(a) for a in args], text=True, capture_output=True,
                          timeout=30, **kwargs)


class ShellConfigAudit(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.build = tempfile.TemporaryDirectory(prefix='dispatch-shell-audit-build-')
        cls.addClassCleanup(cls.build.cleanup)
        build = Path(cls.build.name)
        cls.remote = build / 'remote-shell'
        result = run([os.environ.get('RUSTC', 'rustc'), '--edition', '2024',
                      ROOT / 'test/fixtures/shell-audit.rs', '-o', cls.remote])
        if result.returncode:
            raise RuntimeError(result.stdout + result.stderr)

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='dispatch shell audit ')
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.home = self.root / 'home'
        self.home.mkdir()
        self.bin = self.root / 'bin'
        self.bin.mkdir()
        self.fake = self.bin / 'launcher'
        self.fake.write_text('#!/bin/sh\nprintf WRAPPED; printf " <%s>" "$@"; printf "\\n"\n')
        self.fake.chmod(0o700)
        # A failed integration must never fall through to the user's installed CLIs.
        for name in ['codex', 'ssh']:
            file = self.bin / name
            file.write_text('#!/bin/sh\nprintf "UNWRAPPED '+name+'\\n"\n')
            file.chmod(0o700)
        tmux = self.bin / 'tmux'
        tmux.write_text('#!/bin/sh\nprintf "XDG=<%s>\\n" "$XDG_DATA_DIRS"\n')
        tmux.chmod(0o700)
        self.env = {
            'HOME': str(self.home), 'PATH': str(self.bin) + ':/usr/bin:/bin',
            'AUDIT_BIN': str(self.bin), 'TERM': 'xterm-256color', 'TERM_PROGRAM': 'audit',
            'LANG': 'en_US.UTF-8', 'PS1': '', 'PS2': '', 'BASH_SILENCE_DEPRECATION_WARNING': '1',
            'XDG_CONFIG_HOME': str(self.home / '.config'), 'XDG_DATA_HOME': str(self.home / '.local/share'),
            'XDG_CACHE_HOME': str(self.home / '.cache'), 'CODEX_HOME': str(self.home / '.codex'),
            'TMUX_TMPDIR': str(self.root),
            'DISPATCH_HERDR_DIRECTORY': str(self.root), 'DISPATCH_EXECUTABLE': str(self.fake),
            'DISPATCH_HELPER_EXECUTABLE': str(self.fake),
        }
        self.write('.zprofile', 'export PATH="$AUDIT_BIN:/usr/bin:/bin"\necho PROFILE\n')
        self.write('.bash_profile', 'export PATH="$AUDIT_BIN:/usr/bin:/bin"\necho PROFILE\n')
        self.write('.zshrc', 'echo RC\n')
        self.write('.zlogin', 'echo LOGIN\n')

    def write(self, name, text):
        file = self.home / name
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)
        return file

    def shell(self, mode, shell, probe):
        env = dict(self.env, SHELL=shell)
        if mode == 'local-helper':
            env['GHOSTTY_RESOURCES_DIR'] = str(RESOURCES)
        args = [self.remote, shell, self.home, self.root / 'startup', self.fake]
        # The helper owns startup preparation and detects Ghostty's resources from the environment.
        # Fish's system login configuration may rebuild PATH (macOS path_helper).
        # Restore the fixture PATH before any command probe can resolve a real CLI.
        if Path(shell).name == 'fish':
            probe = 'set -gx PATH $AUDIT_BIN /usr/bin /bin\n' + probe
        return run(args, env=env, cwd=self.home, input=probe + '\nexit\n')

    def output_contains(self, output, expected):
        self.assertIn(expected, output.stdout, output.stdout + '\nSTDERR:\n' + output.stderr)

    def require_bash(self):
        if not Path(BASH).is_file():
            self.skipTest('Set AUDIT_BASH to a modern Bash binary')

    def require_fish(self):
        if not FISH:
            self.skipTest('Set AUDIT_FISH to a Fish binary')

    def test_zsh_startup_and_wrapper_controls(self):
        for mode in ['local-helper', 'remote']:
            with self.subTest(mode=mode):
                result = self.shell(mode, '/bin/zsh', 'codex "two words" ""')
                for marker in ['PROFILE\n', 'RC\n', 'LOGIN\n', 'WRAPPED <launch> <codex> <two words> <>']:
                    self.output_contains(result, marker)

    def test_zsh_redirected_zdotdir_control(self):
        config = self.home / 'config dir'
        config.mkdir()
        self.write('.zshenv', 'ZDOTDIR="$HOME/config dir"\n')
        for file in ['.zprofile', '.zshrc', '.zlogin']:
            (config / file).write_text('echo CUSTOM-'+file+'\n')
        for mode in ['local-helper', 'remote']:
            with self.subTest(mode=mode):
                result = self.shell(mode, '/bin/zsh', 'typeset -f codex')
                for file in ['.zprofile', '.zshrc', '.zlogin']:
                    self.output_contains(result, 'CUSTOM-'+file+'\n')
                self.output_contains(result, 'launch codex')

    def test_bash_profile_controls(self):
        self.require_bash()
        for mode, shell in [('remote', '/bin/bash'), ('remote', BASH), ('local-helper', BASH)]:
            with self.subTest(mode=mode, shell=shell):
                result = self.shell(mode, shell, 'codex "two words" ""')
                self.output_contains(result, 'PROFILE\n')
                self.output_contains(result, 'WRAPPED <launch> <codex> <two words> <>')

    def test_alias_and_function_controls(self):
        for shell in ['/bin/zsh', '/bin/bash']:
            startup = '.zshrc' if shell.endswith('zsh') else '.bash_profile'
            for setup in ['alias codex="printf USER-COMMAND"',
                          'function codex { printf USER-COMMAND; }']:
                with self.subTest(shell=shell, setup=setup):
                    self.write(startup, setup + '\n')
                    self.output_contains(self.shell('remote', shell, 'codex'), 'USER-COMMAND')

    def test_bash_exported_function_control(self):
        self.env['BASH_FUNC_codex%%'] = '() { printf USER-EXPORTED; }'
        for mode in ['local-helper', 'remote']:
            with self.subTest(mode=mode):
                self.output_contains(self.shell(mode, '/bin/bash', 'codex'), 'USER-EXPORTED')

    def test_fish_standard_autoload_and_config_controls(self):
        self.require_fish()
        for startup in ['.config/fish/functions/codex.fish', '.config/fish/config.fish']:
            for mode in ['local-helper', 'remote']:
                with self.subTest(startup=startup, mode=mode):
                    self.write(startup, 'function codex\n echo USER-CODEX\nend\n')
                    self.output_contains(self.shell(mode, FISH, 'codex'), 'USER-CODEX')
            (self.home / startup).unlink()

    def test_fish_late_autoload_remote_control(self):
        self.require_fish()
        self.write('.config/fish/config.fish', 'set -p fish_function_path $HOME/custom-functions\n')
        self.write('custom-functions/codex.fish', 'function codex\n echo USER-CODEX\nend\n')
        self.output_contains(self.shell('remote', FISH, 'codex'), 'USER-CODEX')

    def test_default_local_bash32_reads_profile(self):
        """S1: Ghostty injects nothing into /bin/bash, so the helper's startup files load the profile, once."""
        self.write('.bash_profile', 'export PATH="$AUDIT_BIN:/usr/bin:/bin"\necho PROFILE\n'
                   'HISTFILE=$HOME/.audit_history\nfunction profiled { printf PROFILED; }\n')
        self.env['BASH_FUNC_exported%%'] = '() { printf EXPORTED; }'
        result = self.shell('local-helper', '/bin/bash',
                            'printf "READY\\n"; shopt -qo posix && echo POSIX; echo "HIST=$HISTFILE"; profiled; exported')
        self.output_contains(result, 'READY\n')
        self.assertEqual(result.stdout.count('PROFILE\n'), 1, result.stdout)
        self.assertNotIn('POSIX', result.stdout)
        self.output_contains(result, 'HIST=' + str(self.home / '.audit_history'))
        self.output_contains(result, 'PROFILEDEXPORTED')

    def test_fish_late_autoload_local_preserves_user_command(self):
        """S2: the wrappers are autoload files, so a function folder config.fish or a plugin adds wins."""
        self.require_fish()
        self.write('custom-functions/codex.fish', 'function codex\n echo USER-CODEX\nend\n')
        self.write('custom-functions/ssh.fish', 'function ssh\n echo USER-SSH\nend\n')
        for startup in ['.config/fish/config.fish', '.config/fish/conf.d/plugin.fish']:
            with self.subTest(startup=startup):
                self.write(startup, 'set -p fish_function_path $HOME/custom-functions\n')
                self.output_contains(self.shell('local-helper', FISH, 'codex; ssh'), 'USER-CODEX\nUSER-SSH\n')
            (self.home / startup).unlink()
        # Without a user function the wrappers still run, typed and from scripts.
        result = self.shell('local-helper', FISH, 'codex "two words"; ssh')
        self.output_contains(result, 'WRAPPED <launch> <codex> <two words>')
        self.output_contains(result, 'WRAPPED <ssh>')

    def test_remote_zsh_word_split_preserves_startup(self):
        """S3a: the source operand is quoted, so SH_WORD_SPLIT and a folder with spaces keep every file."""
        self.write('.zshenv', 'setopt SH_WORD_SPLIT\n')
        result = self.shell('remote', '/bin/zsh', 'typeset -f codex')
        for marker in ['PROFILE\n', 'RC\n', 'LOGIN\n']:
            self.output_contains(result, marker)

    def test_remote_zsh_source_alias_preserves_startup(self):
        """S3b: `builtin source` is immune to a user alias for source."""
        self.write('.zshenv', 'alias source="echo SOURCE-INTERCEPT"\n')
        self.output_contains(self.shell('remote', '/bin/zsh', 'typeset -f codex'), 'RC\n')

    def test_local_zsh_word_split_and_source_alias_controls(self):
        for setup in ['setopt SH_WORD_SPLIT', 'alias source="echo SOURCE-INTERCEPT"']:
            with self.subTest(setup=setup):
                self.write('.zshenv', setup + '\n')
                result = self.shell('local-helper', '/bin/zsh', 'typeset -f codex')
                for marker in ['PROFILE\n', 'RC\n', 'LOGIN\n']:
                    self.output_contains(result, marker)

    def test_remote_zsh_unset_zdotdir_with_nounset_control(self):
        self.write('.zshrc', 'unset ZDOTDIR\nsetopt nounset\n')
        self.output_contains(self.shell('remote', '/bin/zsh', 'typeset -f codex'), 'DISPATCH_SSH_HELPER')


if __name__ == '__main__':
    unittest.main()
