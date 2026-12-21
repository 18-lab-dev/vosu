"""Package this tool and list it in a catalog (Python 3.11+).

Writes one ZIP per library, `catalog-v2.json`, and the extracted packages and
registry context that `vosu-package-check` reads.
"""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tomllib
from zipfile import ZIP_DEFLATED, ZipFile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--library', required=True, type=Path, nargs='+', help='built .so and/or .dll')
parser.add_argument('--checker', required=True, type=Path, help='the vosu-package-check executable')
parser.add_argument('--base-url', default='https://example.invalid', help='HTTPS folder the ZIPs will be in')
parser.add_argument('--out', required=True, type=Path)
args = parser.parse_args()

root = Path(__file__).resolve().parent
out = args.out.resolve()
manifest = tomllib.loads((root / 'manifest.toml').read_text(encoding='utf-8'))
backend = manifest['backend']
targets = {Path(entry['library']).name: target for target, entry in backend['targets'].items()}
files = [root / 'manifest.toml', root / 'LICENSE']
files += [p for part in ('web', backend['root']) for p in sorted((root / part).rglob('*')) if p.is_file()]

packages = {}
for library in args.library:
    target = targets.get(library.name)
    if target is None:
        parser.error(f'{library.name} is not one of {", ".join(targets)}')
    contents = {path.relative_to(root).as_posix(): path for path in files}
    contents[f"{backend['root']}/{backend['targets'][target]['library']}"] = library
    package = out / 'extracted' / 'tools' / manifest['id'] / target
    if package.exists():
        shutil.rmtree(package)  # a leftover file would change the backend's digest
    archive = out / f"vosu-tool-{manifest['id']}-{manifest['version']}-{target}.zip"
    archive.parent.mkdir(parents=True, exist_ok=True)
    with ZipFile(archive, 'w', compression=ZIP_DEFLATED) as zip_file:
        for name, source in contents.items():
            (package / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, package / name)
            zip_file.write(package / name, name)
    digest = subprocess.run([args.checker.resolve(), '--backend-digest', package, '--target', target],
                            check=True, stdout=subprocess.PIPE, text=True).stdout.strip()
    packages[target] = {'url': f"{args.base_url.rstrip('/')}/{archive.name}",
                        'sha256': hashlib.sha256(archive.read_bytes()).hexdigest(),
                        'size': archive.stat().st_size, 'backend_sha256': digest}
    print(package)

copied = ('id', 'name', 'version', 'description', 'author', 'homepage', 'host', 'requires', 'optional', 'replaces')
tool = {key: manifest[key] for key in copied if key in manifest}
tool['backend'] = {key: backend[key] for key in ('actions', 'requires', 'optional') if key in backend}
tool['backend']['linux_user_namespaces'] = backend.get('linux', {}).get('user_namespaces', False)
tool['packages'] = packages
catalog = {'catalog_version': 2, 'name': manifest['name'],
           'published': f'{datetime.now(timezone.utc):%Y-%m-%dT%H:%M:%SZ}', 'tools': [tool]}
context = {'format': 1, 'official_sources': [], 'registrations': [],
           'namespace_revisions': [], 'common_defs_schema': {'$defs': {}}}
for name, data in [('catalog-v2.json', catalog), ('registry-context.json', context)]:
    (out / name).write_text(json.dumps(data, indent=2) + '\n', encoding='utf-8')
