#!/usr/bin/env python3
"""Derive the pinned spawn egg atlas array from the vanilla item atlas, read in place."""
import argparse
import hashlib
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OUTPUT = ROOT / 'crates/assets/data/spawn-egg-atlas-1.26.60.json'
ATLAS_KEY = 'spawn_egg'
MASK = 'textures/items/egg_mask'


def strip_jsonc(text):
    """Remove line comments and trailing commas outside strings."""
    result = []
    index = 0
    quote = None
    while index < len(text):
        char = text[index]
        if quote:
            result.append(char)
            if char == '\\' and index + 1 < len(text):
                index += 1
                result.append(text[index])
            elif char == quote:
                quote = None
        elif char in '"\'':
            quote = char
            result.append(char)
        elif text.startswith('//', index):
            index = text.find('\n', index)
            if index < 0:
                break
            result.append('\n')
        else:
            result.append(char)
        index += 1
    without_comments = ''.join(result)
    result = []
    quote = None
    index = 0
    while index < len(without_comments):
        char = without_comments[index]
        if quote:
            result.append(char)
            if char == '\\' and index + 1 < len(without_comments):
                index += 1
                result.append(without_comments[index])
            elif char == quote:
                quote = None
        elif char in '"\'':
            quote = char
            result.append(char)
        elif char == ',':
            lookahead = index + 1
            while lookahead < len(without_comments) and without_comments[lookahead].isspace():
                lookahead += 1
            if lookahead < len(without_comments) and without_comments[lookahead] in '}]':
                index = lookahead - 1
            else:
                result.append(char)
        else:
            result.append(char)
        index += 1
    return ''.join(result)


def generated(atlas_path):
    source = atlas_path.read_bytes()
    atlas = json.loads(strip_jsonc(source.decode('utf-8-sig')))
    textures = atlas['texture_data'][ATLAS_KEY]['textures']
    if (not isinstance(textures, list) or not textures
            or not all(isinstance(path, str) for path in textures)):
        raise ValueError('spawn_egg atlas is not a non-empty path array')
    if MASK not in textures:
        raise ValueError('spawn_egg atlas lacks the shared egg mask')
    if len(set(textures)) != len(textures):
        raise ValueError('spawn_egg atlas repeats a path')
    for path in textures:
        parts = path.split('/')
        if (path.endswith(('.png', '.tga')) or not path.startswith('textures/items/')
                or any(part in ('', '.', '..') for part in parts)):
            raise ValueError(f'spawn_egg atlas path is noncanonical: {path}')
    pinned = json.loads((ROOT / 'assets/vanilla-source.json').read_text())
    release = pinned['tag'].removeprefix('v').split('-', 1)[0]
    return json.dumps({
        'schema': 1,
        'game_version': '.'.join(release.split('.')[:3]),
        'source_tag': pinned['tag'],
        'source_commit': pinned['commit'],
        'source_url': f"https://github.com/Mojang/bedrock-samples/tree/{pinned['commit']}",
        'archive_sha256': pinned['sha256'],
        'atlas_sha256': hashlib.sha256(source).hexdigest(),
        'coverage': 'The pinned item atlas spawn_egg variant array read by description.spawn_egg.texture_index, including the shared egg mask.',
        'atlas_key': ATLAS_KEY,
        'mask_index': textures.index(MASK),
        'textures': textures,
    }, indent=2) + '\n'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('atlas', type=Path, help='existing textures/item_texture.json; never copied')
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    text = generated(args.atlas)
    if args.check:
        if OUTPUT.read_text() != text:
            raise SystemExit('spawn egg atlas facts need regeneration')
        print('Spawn egg atlas facts match the pinned item atlas.')
    else:
        OUTPUT.write_text(text)
        print(f'Generated {OUTPUT.relative_to(ROOT)}')


if __name__ == '__main__':
    main()
