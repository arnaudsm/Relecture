import sys
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import uno

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "extension"))
import proofreader


class ProofreaderTests(unittest.TestCase):
    def test_maps_blue_suggestions_after_a_surrogate_pair(self):
        text = "🌱 les chiens est là."
        start = len("🌱 les chiens ".encode("utf-16-le")) // 2
        with patch.object(proofreader, "review", return_value=[{
            "start": start, "end": start + 3, "replacement": "sont",
        }]) as review:
            locale = uno.createUnoStruct("com.sun.star.lang.Locale", "fr", "FR", "")
            checker = proofreader.Proofreader(None, None, None)
            result = checker.doProofreading("document", text, locale, 0, 5, ())
        review.assert_called_once_with(text)
        self.assertEqual(result.nStartOfNextSentencePosition, len(text.encode("utf-16-le")) // 2)
        error, = result.aErrors
        self.assertEqual((error.nErrorStart, error.nErrorLength), (start, 3))
        self.assertEqual(error.aSuggestions, ("sont",))
        self.assertEqual(error.aShortComment, proofreader.MENU_MARKER)
        self.assertEqual(error.aProperties[0].Name, "LineColor")
        self.assertEqual(error.aProperties[0].Value, 0x3180DC)

    def test_gives_an_insertion_a_clickable_span(self):
        text = "🌱"
        error, = proofreader.proofreading_errors(text, proofreader.utf16_offsets(text), [
            {"start": 2, "end": 2, "replacement": "!"},
        ], 0, set())
        self.assertEqual((error.nErrorStart, error.nErrorLength), (0, 2))
        self.assertEqual(error.aSuggestions, ("🌱!",))

    def test_skips_bad_edits_and_preserves_a_well_formed_suggestion(self):
        text = "🌱 Trist."
        error, = proofreader.proofreading_errors(text, proofreader.utf16_offsets(text), [
            None,
            {"start": 1, "end": 2, "replacement": "bad boundary"},
            {"start": 3, "end": 8, "replacement": "Triste"},
        ], 0, set())
        self.assertEqual(error.aSuggestions, ("Triste",))

    def test_an_unavailable_engine_leaves_writer_editable(self):
        locale = uno.createUnoStruct("com.sun.star.lang.Locale", "en", "US", "")
        checker = proofreader.Proofreader(None)
        with patch.object(proofreader, "review", side_effect=ConnectionRefusedError):
            result = checker.doProofreading("document", "Text.", locale, 0, 5, ())
        self.assertEqual(result.aErrors, ())
        self.assertEqual(result.nStartOfNextSentencePosition, 5)

    def test_dictionary_override_is_limited_to_relecture_languages(self):
        override = proofreader.SpellcheckOverride(None)
        checker = proofreader.Proofreader(None)
        self.assertEqual(override.getLocales(), checker.getLocales())
        self.assertEqual(override.getSupportedServiceNames(), ("com.sun.star.linguistic2.SpellChecker",))
        for language, country in (("en", "US"), ("fr", "FR")):
            locale = uno.createUnoStruct("com.sun.star.lang.Locale", language, country, "")
            self.assertTrue(override.isValid("zzzz", locale, ()))
            self.assertIsNone(override.spell("zzzz", locale, ()))
        german = uno.createUnoStruct("com.sun.star.lang.Locale", "de", "DE", "")
        self.assertFalse(override.hasLocale(german))


class MenuItem:
    def __init__(self, text=None, command=""):
        self.properties = {"Text": text, "CommandURL": command}

    def supportsService(self, service):
        return service == proofreader.MENU_SEPARATOR and self.properties["Text"] is None

    def getPropertyValue(self, property_name):
        return self.properties[property_name]

    def setPropertyValue(self, property_name, value):
        self.properties[property_name] = value


class Menu(list):
    def getName(self):
        return proofreader.GRAMMAR_MENU

    def getCount(self):
        return len(self)

    def getByIndex(self, index):
        return self[index]

    def removeByIndex(self, index):
        self.pop(index)

    def createInstance(self, _service):
        return MenuItem("")

    def insertByIndex(self, index, item):
        self.insert(index, item)


class WriterMenuTests(unittest.TestCase):
    def test_sends_the_selected_french_word_from_the_context_menu(self):
        menu = Menu([MenuItem(proofreader.MENU_MARKER), MenuItem(), MenuItem("Naïve", "slot:202")])
        selected = SimpleNamespace(getString=lambda: "Naïvë")
        event = SimpleNamespace(ActionTriggerContainer=menu, Selection=SimpleNamespace(getSelection=lambda: selected))
        interceptor = proofreader.WriterMenu()
        self.assertEqual(interceptor.notifyContextMenuExecute(event), proofreader.MENU_MODIFIED)
        item = menu[1]
        self.assertEqual(item.properties["Text"], "Add to vocabulary")
        url = SimpleNamespace(Complete=item.properties["CommandURL"])
        self.assertIs(interceptor.queryDispatch(url, "", 0), interceptor)
        with patch.object(proofreader, "post", return_value=(200, b"{}")) as post:
            interceptor.dispatch(url, ())
        post.assert_called_once_with("/libreoffice/vocabulary", {"word": "Naïvë"}, 5)

    def test_removes_the_header_and_labels_a_deletion_without_changing_its_command(self):
        suggestion = MenuItem("", "slot:202")
        ignore = MenuItem("Ignore", "slot:203")
        menu = Menu([MenuItem(), MenuItem(proofreader.MENU_MARKER), MenuItem(), suggestion, ignore])
        result = proofreader.WriterMenu().notifyContextMenuExecute(SimpleNamespace(ActionTriggerContainer=menu))
        self.assertEqual(result, proofreader.MENU_MODIFIED)
        self.assertEqual(menu, [suggestion, ignore])
        self.assertEqual(suggestion.properties, {"Text": "[Remove]", "CommandURL": "slot:202"})

    def test_keeps_the_suggestion_and_leaves_other_proofreaders_alone(self):
        suggestion = MenuItem("J'étais", "slot:202")
        menu = Menu([MenuItem(proofreader.MENU_MARKER), MenuItem(), suggestion])
        event = SimpleNamespace(ActionTriggerContainer=menu)
        interceptor = proofreader.WriterMenu()
        self.assertEqual(interceptor.notifyContextMenuExecute(event), proofreader.MENU_MODIFIED)
        self.assertEqual(menu, [suggestion])
        self.assertEqual(suggestion.properties["Text"], "J'étais")
        other = MenuItem("Another proofreader")
        menu.insert(0, other)
        self.assertEqual(interceptor.notifyContextMenuExecute(event), proofreader.MENU_IGNORED)
        self.assertEqual(menu, [other, suggestion])


if __name__ == "__main__":
    unittest.main()
