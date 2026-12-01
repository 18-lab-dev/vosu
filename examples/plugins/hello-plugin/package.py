"""Stage a built Hello plugin and create inputs for vosu-package-check (Python 3.11+)."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import tempfile
import tomllib
from zipfile import ZIP_DEFLATED, ZipFile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--library', required=True, type=Path, help='built .so or .dll')
parser.add_argument('--out', required=True, type=Path)
args = parser.parse_args()
root = Path(__file__).resolve().parent
manifest = tomllib.loads((root / 'manifest.toml').read_text(encoding='utf-8'))
match = next(((target, Path(entry['library'])) for target, entry in manifest['targets'].items()
              if Path(entry['library']).name == args.library.name), None)
if match is None:
    parser.error('expected libvosu_hello_plugin.so (Linux) or vosu_hello_plugin.dll (Windows)')
target, library = match
out = args.out.resolve()
plugin_id = manifest['id']
package = out / 'extracted' / 'plugins' / plugin_id / target
assets = ['manifest.toml', 'settings.schema.json', 'greet-args.schema.json', 'greet-result.schema.json']
(package / library.parent).mkdir(parents=True, exist_ok=True)
for name in assets:
    shutil.copyfile(root / name, package / name)
# A running Linux process may still have the previous inode mapped.
with tempfile.TemporaryDirectory(dir=package / library.parent) as scratch:
    staged = Path(scratch) / library.name
    shutil.copyfile(args.library, staged)
    os.replace(staged, package / library)
archive = out / f"vosu-plugin-{plugin_id}-{manifest['version']}-{target}.zip"
with ZipFile(archive, 'w', compression=ZIP_DEFLATED) as zip_file:
    for name in [*assets, library.as_posix()]:
        zip_file.write(package / name, name)
with archive.open('rb') as stream:
    digest = hashlib.file_digest(stream, 'sha256').hexdigest()
entry = {key: manifest[key] for key in ('id', 'name', 'version', 'host', 'runtime', 'provides', 'actions')}
entry['packages'] = {target: {'url': f'https://example.invalid/{archive.name}',
                            'sha256': digest, 'size': archive.stat().st_size}}
catalog = {'catalog_version': 2, 'name': 'Hello plugin example',
           'published': '2026-12-01T00:00:00Z', 'plugins': [entry]}
context = {'format': 1, 'official_sources': [], 'registrations': [],
           'namespace_revisions': [], 'common_defs_schema': {'$defs': {}}}
for name, data in [('catalog-v2.json', catalog), ('registry-context.json', context)]:
    (out / name).write_text(json.dumps(data, indent=2) + '\n', encoding='utf-8')
print(package)
