"""LibreOffice Writer client for the local Relecture desktop engine."""

import http.client
import json
import re
import threading
import time
import unicodedata
from urllib.parse import quote, unquote

import uno
import unohelper
from com.sun.star.awt import XCallback
from com.sun.star.frame import XDispatch, XDispatchProviderInterceptor, XTerminateListener
from com.sun.star.lang import XServiceDisplayName, XServiceInfo
from com.sun.star.linguistic2 import XProofreader, XSpellChecker
from com.sun.star.task import XJob
from com.sun.star.ui import XContextMenuInterceptor
from com.sun.star.uno import Exception as UnoException


LOCALES = {
    "en": ("", "AU", "CA", "GB", "IE", "IN", "NZ", "PH", "US", "ZA"),
    "fr": ("", "BE", "CA", "CH", "FR", "LU", "MC"),
}
MARKUP = uno.getConstantByName("com.sun.star.text.TextMarkupType.PROOFREADING")
MAX_REVIEW_CHARS = 500
# Writer always inserts a menu item for the short comment. An invisible marker
# lets the interceptor identify Relecture's item without touching other menus.
MENU_MARKER = "\u2063"
GRAMMAR_MENU = "private:resource/GrammarContextMenu"
MENU_SEPARATOR = "com.sun.star.ui.ActionTriggerSeparator"
MENU_IGNORED = uno.Enum("com.sun.star.ui.ContextMenuInterceptorAction", "IGNORED")
MENU_MODIFIED = uno.Enum("com.sun.star.ui.ContextMenuInterceptorAction", "CONTINUE_MODIFIED")
ADD_WORD_COMMAND = "vnd.relecture:AddToVocabulary/"
PROOFREAD_AGAIN = uno.getConstantByName("com.sun.star.linguistic2.LinguServiceEventFlags.PROOFREAD_AGAIN")
WORDS = re.compile(r"[^\W_]+(?:['_’ʼ＇\-‐‑][^\W_]+)*")


def utf16_offsets(text):
    offsets = {0: 0}
    position = 0
    for index, character in enumerate(text, 1):
        position += 2 if ord(character) > 0xFFFF else 1
        offsets[position] = index
    return offsets


def request(method, path, timeout, body=None):
    # HTTPConnection only uses this local address. It neither follows redirects nor uses proxies.
    connection = http.client.HTTPConnection("127.0.0.1", 39150, timeout=timeout)
    try:
        connection.request(
            method, path, body,
            {"Content-Type": "application/json", "User-Agent": "RelectureLibreOffice/1.0"},
        )
        response = connection.getresponse()
        return response.status, response.read(65_536) if response.status == 200 else b""
    finally:
        connection.close()


def post(path, payload, timeout):
    return request("POST", path, timeout, json.dumps(payload, ensure_ascii=False).encode("utf-8"))


def vocabulary_revision():
    status, payload = request("GET", "/libreoffice/status", 0.75)
    if status == 200:
        return json.loads(payload).get("vocabularyRevision")
    return None


def review(text):
    for delay in (0, 0.25, 0.6):
        if delay:
            time.sleep(delay)
        status, response = post("/libreoffice/review", {"text": text}, 45)
        if status == 409:
            continue
        if status != 200:
            raise OSError(f"Relecture returned HTTP {status}")
        result = json.loads(response)
        if _vocabulary_watch:
            _vocabulary_watch.observe_review(result.get("vocabularyRevision"))
        return result["edits"]
    raise OSError("Relecture is checking another passage")


def proofreading_errors(text, offsets, edits, start_of_sentence, ignored):
    errors = []
    for edit in edits:
        if not isinstance(edit, dict):
            continue
        start, end = edit.get("start"), edit.get("end")
        replacement = edit.get("replacement")
        if (
            type(start) is not int or type(end) is not int
            or start not in offsets or end not in offsets or start > end
            or start < start_of_sentence or not isinstance(replacement, str)
            or any(character in replacement for character in "\r\n\0")
        ):
            continue
        if start == end:
            # Writer needs a nonempty marked span to present a suggestion.
            if start > start_of_sentence:
                previous = text[offsets[start] - 1]
                start -= 2 if ord(previous) > 0xFFFF else 1
                replacement = previous + replacement
            elif offsets[end] < len(text):
                following = text[offsets[end]]
                end += 2 if ord(following) > 0xFFFF else 1
                replacement += following
        original = text[offsets[start]:offsets[end]]
        if not original or original == replacement:
            continue
        rule = f"Relecture:{original}→{replacement}"
        if rule in ignored:
            continue
        error = uno.createUnoStruct("com.sun.star.linguistic2.SingleProofreadingError")
        error.nErrorStart = start
        error.nErrorLength = end - start
        error.nErrorType = MARKUP
        error.aRuleIdentifier = rule
        error.aSuggestions = (replacement,)
        error.aShortComment = MENU_MARKER
        error.aFullComment = "Spelling and grammar suggestion from Relecture."
        color = uno.createUnoStruct("com.sun.star.beans.PropertyValue")
        color.Name = "LineColor"
        color.Value = uno.Any("long", 0x3180DC)
        error.aProperties = (color,)
        errors.append(error)
    return tuple(errors)


class LinguisticService(unohelper.Base, XServiceInfo, XServiceDisplayName):
    def getImplementationName(self):
        return self.implementation

    def supportsService(self, service):
        return service in self.services

    def getSupportedServiceNames(self):
        return self.services

    def getServiceDisplayName(self, _locale):
        return self.display_name

    def getLocales(self):
        return tuple(
            uno.createUnoStruct("com.sun.star.lang.Locale", language, country, "")
            for language, countries in LOCALES.items() for country in countries
        )

    def hasLocale(self, locale):
        return locale.Language in LOCALES


class Proofreader(LinguisticService, XProofreader):
    implementation = "at.arnaud.Relecture.LibreOffice.Proofreader"
    services = ("com.sun.star.linguistic2.Proofreader",)
    display_name = "Relecture"

    def __init__(self, _context, *_arguments):
        self.ignored = set()

    def isSpellChecker(self):
        return False

    def ignoreRule(self, rule, _locale):
        self.ignored.add(rule)

    def resetIgnoreRules(self):
        self.ignored.clear()

    def doProofreading(self, document, text, locale, start, _suggested_end, _properties):
        offsets = utf16_offsets(text)
        end = next(reversed(offsets))
        result = uno.createUnoStruct("com.sun.star.linguistic2.ProofreadingResult")
        result.aDocumentIdentifier = document
        result.aText = text
        result.aLocale = locale
        result.nStartOfSentencePosition = start
        result.nBehindEndOfSentencePosition = end
        result.nStartOfNextSentencePosition = end
        result.xProofreader = self
        if (
            self.hasLocale(locale) and text.strip() and len(text) <= MAX_REVIEW_CHARS
            and not any(character in text for character in "\r\n\0") and start < end
        ):
            try:
                result.aErrors = proofreading_errors(text, offsets, review(text), start, self.ignored)
            except (OSError, ValueError, http.client.HTTPException, KeyError, TypeError):
                # The desktop app can be closed or busy. Leave the text editable.
                pass
        return result


class SpellcheckOverride(LinguisticService, XSpellChecker):
    implementation = "at.arnaud.Relecture.LibreOffice.SpellcheckOverride"
    services = ("com.sun.star.linguistic2.SpellChecker",)
    display_name = "Relecture (hide dictionary underlines)"

    def __init__(self, _context, *_arguments):
        pass

    # Writer shares one toggle for automatic spelling and proofreading. The
    # dispatcher accepts a word if any configured spelling service accepts it.
    # Let the paragraph proofreader report both kinds of errors in its blue marks.
    def isValid(self, _word, locale, _properties):
        return self.hasLocale(locale)

    def spell(self, _word, _locale, _properties):
        return None


def selected_words(event):
    supplier = getattr(event, "Selection", None)
    if not supplier:
        return ()
    selection = supplier.getSelection()
    if hasattr(selection, "getCount"):
        if selection.getCount() != 1:
            return ()
        selection = selection.getByIndex(0)
    if not hasattr(selection, "getString"):
        return ()
    text = unicodedata.normalize("NFC", selection.getString())
    return tuple(dict.fromkeys(word for word in WORDS.findall(text) if any(c.isalpha() for c in word)))


def recheck_documents(context, source):
    try:
        iterator = context.ServiceManager.createInstanceWithContext(
            "com.sun.star.linguistic2.ProofreadingIterator", context
        )
        event = uno.createUnoStruct("com.sun.star.linguistic2.LinguServiceEvent", source, PROOFREAD_AGAIN)
        iterator.processLinguServiceEvent(event)
    except (UnoException, AttributeError):
        pass


class VocabularyWatch(unohelper.Base, XCallback, XTerminateListener):
    def __init__(self, context):
        self.context = context
        self.revision = None
        self.queued = False
        self.lock = threading.Lock()
        self.stopped = threading.Event()
        self.callback = context.ServiceManager.createInstanceWithContext("com.sun.star.awt.AsyncCallback", context)
        desktop = context.ServiceManager.createInstanceWithContext("com.sun.star.frame.Desktop", context)
        desktop.addTerminateListener(self)
        threading.Thread(target=self.poll, daemon=True, name="RelectureVocabulary").start()

    def observe_review(self, revision):
        if isinstance(revision, str):
            with self.lock:
                if self.revision is None:
                    self.revision = revision

    def observe_status(self, revision):
        if not isinstance(revision, str):
            return
        with self.lock:
            changed = self.revision is not None and self.revision != revision
            self.revision = revision
            if not changed or self.queued:
                return
            self.queued = True
        try:
            self.callback.addCallback(self, None)
        except (UnoException, AttributeError):
            with self.lock:
                self.queued = False

    def poll(self):
        while not self.stopped.is_set():
            try:
                self.observe_status(vocabulary_revision())
            except (OSError, ValueError, http.client.HTTPException):
                pass
            self.stopped.wait(1.5)

    def notify(self, _data):
        with self.lock:
            self.queued = False
        if not self.stopped.is_set():
            recheck_documents(self.context, self)

    def queryTermination(self, _event):
        pass

    def notifyTermination(self, _event):
        self.stopped.set()

    def disposing(self, _event):
        self.stopped.set()


_vocabulary_watch = None


class WriterMenu(unohelper.Base, XContextMenuInterceptor, XDispatchProviderInterceptor, XDispatch):
    def __init__(self, context=None, frame=None):
        self.context = context
        self.frame = frame
        self.master = None
        self.slave = None

    def notifyContextMenuExecute(self, event):
        menu = event.ActionTriggerContainer
        if menu.getName() != GRAMMAR_MENU:
            return MENU_IGNORED

        for index in range(menu.getCount()):
            item = menu.getByIndex(index)
            if not item.supportsService(MENU_SEPARATOR):
                break
        else:
            return MENU_IGNORED
        if item.getPropertyValue("Text") != MENU_MARKER:
            return MENU_IGNORED

        for first_suggestion in range(index + 1, menu.getCount()):
            suggestion = menu.getByIndex(first_suggestion)
            if not suggestion.supportsService(MENU_SEPARATOR):
                break
        else:
            return MENU_IGNORED

        # Writer executes the original suggestion by its slot ID. Only change
        # the displayed text, leaving the underlying replacement empty.
        if suggestion.getPropertyValue("Text") == "":
            suggestion.setPropertyValue("Text", "[Remove]")
        for _ in range(first_suggestion):
            menu.removeByIndex(0)
        words = selected_words(event)
        for index, word in enumerate(words, 1):
            entry = menu.createInstance("com.sun.star.ui.ActionTrigger")
            label = "Add to vocabulary" if len(words) == 1 else f"Add “{word}” to vocabulary"
            entry.setPropertyValue("Text", label)
            entry.setPropertyValue("CommandURL", ADD_WORD_COMMAND + quote(word, safe=""))
            menu.insertByIndex(index, entry)
        return MENU_MODIFIED

    def getMasterDispatchProvider(self):
        return self.master

    def setMasterDispatchProvider(self, provider):
        self.master = provider

    def getSlaveDispatchProvider(self):
        return self.slave

    def setSlaveDispatchProvider(self, provider):
        self.slave = provider

    def queryDispatch(self, url, target, flags):
        if url.Complete.startswith(ADD_WORD_COMMAND):
            return self
        return self.slave.queryDispatch(url, target, flags) if self.slave else None

    def queryDispatches(self, requests):
        return tuple(self.queryDispatch(item.FeatureURL, item.FrameName, item.SearchFlags) for item in requests)

    def dispatch(self, url, _arguments):
        if not url.Complete.startswith(ADD_WORD_COMMAND):
            return
        word = unquote(url.Complete[len(ADD_WORD_COMMAND):])
        try:
            status, _ = post("/libreoffice/vocabulary", {"word": word}, 5)
        except (OSError, http.client.HTTPException):
            status = 0
        if status != 200:
            if self.frame:
                toolkit = self.context.ServiceManager.createInstanceWithContext("com.sun.star.awt.Toolkit", self.context)
                kind = uno.Enum("com.sun.star.awt.MessageBoxType", "ERRORBOX")
                toolkit.createMessageBox(
                    self.frame.getContainerWindow(), kind, 1, "Relecture", "Could not save the word in Relecture."
                ).execute()
            return
        if self.context:
            recheck_documents(self.context, self)

    def addStatusListener(self, _listener, _url):
        pass

    def removeStatusListener(self, _listener, _url):
        pass


class RegisterWriterMenu(unohelper.Base, XJob):
    implementation = "at.arnaud.Relecture.LibreOffice.RegisterWriterMenu"
    services = ("com.sun.star.task.Job",)

    def __init__(self, context):
        self.context = context

    def execute(self, arguments):
        global _vocabulary_watch
        environment = next((arg.Value for arg in arguments if arg.Name == "Environment"), ())
        model = next((arg.Value for arg in environment if arg.Name == "Model"), None)
        if model and model.supportsService("com.sun.star.text.TextDocument"):
            if _vocabulary_watch is None:
                try:
                    _vocabulary_watch = VocabularyWatch(self.context)
                except (UnoException, AttributeError):
                    pass
            controller = model.getCurrentController()
            if controller:
                frame = controller.getFrame()
                if frame:
                    interceptor = WriterMenu(self.context, frame)
                    frame.registerDispatchProviderInterceptor(interceptor)
                    controller.registerContextMenuInterceptor(interceptor)


g_ImplementationHelper = unohelper.ImplementationHelper()
for service in (Proofreader, SpellcheckOverride, RegisterWriterMenu):
    g_ImplementationHelper.addImplementation(service, service.implementation, service.services)
