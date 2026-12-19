"""Bundle the notices of the crates actually selected for the Android targets."""
import json
import pathlib
import subprocess
import sys

root = pathlib.Path(__file__).resolve().parent.parent
out = pathlib.Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)
packages = {}
for target in sys.argv[2:]:
    meta = json.loads(subprocess.check_output(
        ['cargo', 'metadata', '--locked', '--format-version', '1', '--filter-platform', target], cwd=root
    ))
    for item in meta['packages']:
        if item['name'] != 'github-turbo':
            packages[item['name'] + '-' + item['version']] = item


def read_notices(directory):
    files = sorted(p for p in directory.iterdir() if p.is_file()
                   and p.name.upper().startswith(('LICENSE', 'COPYRIGHT', 'NOTICE', 'COPYING', 'UNLICENSE')))
    return '\n'.join(p.read_text(encoding='utf-8-sig', errors='replace') for p in files)


parts = ['GitHubTurbo\n' + (root/'LICENSE').read_text(encoding='utf-8-sig')]
for file in sorted((root/'third-party').rglob('*')):
    if file.is_file():
        parts.append(file.relative_to(root).as_posix() + '\n' + file.read_text(encoding='utf-8-sig'))
missing = []
for key, item in sorted(packages.items()):
    text = read_notices(pathlib.Path(item['manifest_path']).parent)
    supplied = root/'assets'/'crate-licenses'/key
    if not text and supplied.is_dir():
        text = read_notices(supplied)
    if not text:
        missing.append(key)
    parts.append('{}\n{}\n{}\n{}'.format(key, item['license'], item['repository'] or '', text))
if missing:
    raise SystemExit('Missing Android license text: ' + ', '.join(missing))
(out/'licenses.txt').write_text('\n\n────────────────────\n\n'.join(parts), encoding='utf-8')
print('Bundled notices for {} Android dependencies.'.format(len(packages)))
