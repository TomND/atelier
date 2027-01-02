import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from windows_pictures import record


class WindowsPictures(unittest.TestCase):
    def test_compare_the_new_set_and_keep_the_review_sheet(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            old = root / 'tests/golden/gui'
            old.mkdir(parents=True)
            (old / 'demo.png').write_bytes(b'old')
            (old / 'demo.actual.png').touch()
            (old / 'linux-1x').mkdir()

            def capture(command, *, env, check):
                self.assertTrue(check)
                pictures = Path(env['CANVAS_GOLDEN_DIR'])
                self.assertEqual([p.name for p in pictures.iterdir()], ['demo.png'])
                shot = pictures / 'demo.png'
                if '--update' in command:
                    self.assertEqual(shot.read_bytes(), b'old')
                    shot.write_bytes(b'new')
                    (pictures / 'demo.look.png').touch()
                else:
                    self.assertEqual(shot.read_bytes(), b'new')

            with patch.dict(os.environ, CANVAS_GOLDEN_DIR=str(old)), patch('subprocess.run', side_effect=capture) as run:
                result = record(root, 'atelier.exe')
                self.assertEqual(run.call_count, 2)
                self.assertTrue((result / 'sheets/demo.look.png').is_file())
                run.side_effect = subprocess.CalledProcessError(1, 'atelier.exe')
                with self.assertRaises(subprocess.CalledProcessError):
                    record(root, 'atelier.exe')
                self.assertEqual(run.call_count, 3)
            self.assertEqual((old / 'demo.png').read_bytes(), b'old')


if __name__ == '__main__':
    unittest.main()
