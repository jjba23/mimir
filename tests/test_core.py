"""Unit tests for the parsing helpers and the output-directory safety checks (stdlib unittest; run with `python3 -m unittest`)."""
from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from workatlas import cli, deep, lisp
from workatlas.textutil import first, kdoc_before


class SchemeTests(unittest.TestCase):
    SRC: str = (
        ";; Greets people.\n"
        + "(define-module (demo greet)\n  #:use-module (ice-9 format)\n  #:export (hello))\n"
        + "(define (hello name)\n  \"Say hello to NAME.\"\n  (format #f \"hi ~a\" name))\n"
        + "(define-record-type <person> (make-person name) person? (name person-name))\n"
    )

    def test_module_exports_and_docs(self) -> None:
        res = lisp.scheme_file("src/greet.scm", self.SRC)
        self.assertEqual(res["own"], ["demo greet"])
        hello = next(s for s in res["symbols"] if s["name"] == "hello")
        self.assertTrue(hello["public"])
        self.assertEqual(hello["doc"], "Say hello to NAME.")
        self.assertEqual(res["records"][0]["name"], "person")
        self.assertIn("ice-9 format", res["import_names"])


class ElispTests(unittest.TestCase):
    def test_defun_and_command(self) -> None:
        src = "(defun demo-run (arg)\n  \"Run ARG.\"\n  (interactive)\n  arg)\n(provide 'demo)\n(ert-deftest demo-test () t)\n"
        res = lisp.elisp_file("demo.el", src)
        sym = res["symbols"][0]
        self.assertEqual((sym["name"], sym["doc"], sym.get("command")), ("demo-run", "Run ARG.", True))
        self.assertEqual(res["tests"], 1)


class DepsTests(unittest.TestCase):
    def test_pom_versions_resolve_properties(self) -> None:
        pom = (
            "<project><properties><kafka.version>3.7.0</kafka.version></properties><dependencies><dependency>"
            + "<groupId>org.apache.kafka</groupId><artifactId>kafka-clients</artifactId><version>${kafka.version}</version>"
            + "</dependency></dependencies></project>"
        )
        deps = deep.parse_deps("pom.xml", pom)
        self.assertEqual([(d["name"], d["version"]) for d in deps], [("org.apache.kafka:kafka-clients", "3.7.0")])

    def test_gradle(self) -> None:
        deps = deep.parse_deps("build.gradle.kts", 'implementation("io.mockk:mockk:1.13")')
        self.assertEqual(deps[0]["scope"], "implementation")

    def test_cycles(self) -> None:
        self.assertEqual(deep.tarjan({"a": {"b"}, "b": {"a"}, "c": set()}), [["a", "b"]])


class HelperTests(unittest.TestCase):
    def test_first_default(self) -> None:
        self.assertEqual(first(r"x(\d)", "x7"), "7")
        self.assertEqual(first(r"y(\d)", "x7", "none"), "none")

    def test_kdoc(self) -> None:
        text = "/** Does a thing. More. */\n@Service\nclass A"
        self.assertEqual(kdoc_before(text, text.index("class")), "Does a thing.")


class CleanOutputTests(unittest.TestCase):
    def test_refuses_foreign_directory(self) -> None:
        with tempfile.TemporaryDirectory() as t:
            out = Path(t) / "out"
            out.mkdir()
            _ = (out / "keep.txt").write_text("x")
            with self.assertRaises(SystemExit):
                cli.clean_output(out, [Path(t) / "src"])
            self.assertTrue((out / "keep.txt").exists())

    def test_wipes_previous_atlas(self) -> None:
        with tempfile.TemporaryDirectory() as t:
            out = Path(t) / "out"
            cli.clean_output(out, [Path(t) / "src"])
            _ = (out / "stale.html").write_text("x")
            cli.clean_output(out, [Path(t) / "src"])
            self.assertFalse((out / "stale.html").exists())
            self.assertTrue((out / cli.MARKER).exists())

    def test_refuses_source_dir(self) -> None:
        with tempfile.TemporaryDirectory() as t:
            with self.assertRaises(SystemExit):
                cli.clean_output(Path(t), [Path(t)])


if __name__ == "__main__":
    _ = unittest.main()
