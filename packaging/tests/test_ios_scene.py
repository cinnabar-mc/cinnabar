"""Check the scene delegate that UIKit looks up when the iOS app launches."""

from pathlib import Path
import plistlib
import re
import unittest


ROOT = Path(__file__).resolve().parents[2]


class SceneManifestTests(unittest.TestCase):
    def test_application_scene_names_registered_delegate(self):
        with (ROOT / "packaging/ios/Info.plist.in").open("rb") as template:
            manifest = plistlib.load(template)["UIApplicationSceneManifest"]
        scene, = manifest["UISceneConfigurations"]["UIWindowSceneSessionRoleApplication"]
        source = (ROOT / "crates/client-shell/src/ios_scene.rs").read_text()
        registered = re.search(r'#\[name\s*=\s*"([^"]+)"\s*\]\s*struct\s+GameSceneDelegate\b', source)
        self.assertIsNotNone(registered, "expected an Objective-C class name on GameSceneDelegate")
        self.assertEqual(scene["UISceneDelegateClassName"], registered[1])
