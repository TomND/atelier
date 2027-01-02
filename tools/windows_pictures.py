"""Record and check a candidate Windows set on the reference desktop."""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def record(root, exe):
    target = root / 'target'
    target.mkdir(exist_ok=True)
    review = Path(tempfile.mkdtemp(prefix='windows-pictures-', dir=target))
    print(f'Windows picture review: {review}', flush=True)
    pictures = review / 'pictures'
    sheets = review / 'sheets'
    pictures.mkdir()
    sheets.mkdir()
    for shot in (root / 'tests/golden/gui').glob('*.png'):
        if not shot.name.endswith(('.actual.png', '.diff.png', '.look.png')):
            shutil.copyfile(shot, pictures / shot.name)

    command = [exe, 'selftest', '--client', 'gui', '--golden']
    env = dict(os.environ, CANVAS_GOLDEN_DIR=str(pictures))
    subprocess.run([*command, '--update'], env=env, check=True)
    # The comparison removes the previous run's sheets, even on success.
    for sheet in pictures.glob('*.look.png'):
        sheet.rename(sheets / sheet.name)
    subprocess.run(command, env=env, check=True)
    return review


if __name__ == '__main__':
    root = Path(__file__).resolve().parents[1]
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('exe', nargs='?', type=Path, default=root / 'target/release/atelier.exe')
    args = parser.parse_args()
    if sys.platform != 'win32' or os.environ.get('CI'):
        parser.error('Record on the Windows reference desktop (RTX 3070, 125% DPI), outside CI.')
    review = record(root, args.exe.resolve(strict=True))
    print(f'Review {review / "sheets"} and copy only intended PNGs from {review / "pictures"} to tests/golden/gui.')
