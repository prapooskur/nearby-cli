#!/usr/bin/env python3
"""Build an external Google UKEY2 test peer, then exercise nby's implementation.

Requires Python 3, git, JDK 11+, Cargo, and Linux x86-64. All reference sources,
generated code and dependencies live in a temporary directory and are removed
when the check finishes. They are never included in the nby application.
"""
import hashlib
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
REVISION = '10fc737aa901e873a3367e7e26b88eb01cd55d69'
MAVEN = 'https://repo.maven.apache.org/maven2/'
ARTIFACTS = {
    'protobuf.jar': (
        'com/google/protobuf/protobuf-java/3.19.6/protobuf-java-3.19.6.jar',
        '6a9a2dff91dcf71f85be71ae971f6164b5a631dcd34bff08f0618535ca44ad02'),
    'guava.jar': (
        'com/google/guava/guava/19.0/guava-19.0.jar',
        '58d4cc2e05ebb012bbac568b032f75623be1cb6fb096f3c60c72a86f7f057de4'),
    'jsr305.jar': (
        'com/google/code/findbugs/jsr305/3.0.0/jsr305-3.0.0.jar',
        'bec0b24dcb23f9670172724826584802b80ae6cbdaba03bdebdef9327b962f6a'),
    'protoc': (
        'com/google/protobuf/protoc/3.19.6/protoc-3.19.6-linux-x86_64.exe',
        '7cb7344da51c3fa0ff2078a05edeadcb91d53e99f8b6cbe9ffc7f7b97cfe3b0f'),
}


def run(*args, **kwargs):
    subprocess.run([str(arg) for arg in args], check=True, timeout=180, **kwargs)


def main():
    if platform.system() != 'Linux' or platform.machine() not in ('x86_64', 'AMD64'):
        raise SystemExit('This optional test helper currently supports Linux x86-64.')
    for executable in ('git', 'javac', 'java', 'cargo'):
        if not shutil.which(executable):
            raise SystemExit(f'Missing test prerequisite: {executable}')
    with tempfile.TemporaryDirectory(prefix='nby-reference-') as directory:
        work = Path(directory)
        source, deps, generated, classes = (work / p for p in ('source', 'deps', 'generated', 'classes'))
        for path in (source, deps, generated, classes):
            path.mkdir()
        print(f'Building external Google UKEY2 revision {REVISION}', flush=True)
        run('git', 'init', '--quiet', source)
        run('git', '-C', source, 'fetch', '--quiet', '--depth=1',
            'https://github.com/google/ukey2.git', REVISION)
        run('git', '-C', source, 'checkout', '--quiet', '--detach', REVISION)
        for name, (url, expected) in ARTIFACTS.items():
            with urllib.request.urlopen(MAVEN + url, timeout=30) as response:
                data = response.read(16 * 1024 * 1024)
            if hashlib.sha256(data).hexdigest() != expected:
                raise RuntimeError(f'Checksum mismatch for {name}')
            (deps / name).write_bytes(data)
        (deps / 'protoc').chmod(0o755)
        proto = source / 'src/main/proto'
        run(deps / 'protoc', '-I', proto, f'--java_out={generated}', *sorted(proto.glob('*.proto')))
        sources = sorted((source / 'src/main/java').rglob('*.java')) + sorted(generated.rglob('*.java'))
        # javac supports argument files. Quote paths so TMPDIR may contain spaces.
        sources.append(ROOT / 'tests/reference/Ukey2Peer.java')
        argfile = work / 'sources.txt'
        argfile.write_text('\n'.join('"' + str(path).replace('\\', '\\\\').replace('"', '\\"') + '"' for path in sources))
        run('javac', '--release', '8', '-Xlint:-options', '-cp', str(deps / '*'),
            '-d', classes, '@' + str(argfile))
        env = dict(os.environ, NBY_REFERENCE_CLASSPATH=os.pathsep.join((str(classes), str(deps / '*'))))
        run('cargo', 'test', '--locked', '--test', 'reference_interop', '--', '--ignored',
            cwd=ROOT, env=env)
        print('PASS: 32 Google-reference handshakes (both roles), matching PINs, 128 encrypted round trips.', flush=True)


if __name__ == '__main__':
    main()
