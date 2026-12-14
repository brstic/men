#!/usr/bin/env python3
"""Generates tests/eval/dataset-v3.json: dataset v2 + ~80 harder questions.

New categories: cross-lingual (English questions about Serbian knowledge and back), personal (the user's own
facts and preferences, scope personal), entity (people/servers recorded in facts), period (a time window named
in the question: "in the last 10 days"), updated (the current version of a fact that changed), paraphrase2
(code located by a description with no shared words), negative2 (plausible questions with no answer)."""
import json, os

here = os.path.dirname(os.path.abspath(__file__))
d = json.load(open(os.path.join(here, "dataset-v2.json")))
d["version"] = 3

M = d["memories"]
# the user's own facts (scope personal: apply in every project)
M += [
    {"days_ago": 50, "kind": "preference", "scope": "personal", "text": "Odgovaraj mi na srpskom, latinicom, sa dijakriticima"},
    {"days_ago": 48, "kind": "preference", "scope": "personal", "text": "I prefer short answers with the code first and the explanation after"},
    {"days_ago": 45, "kind": "fact", "scope": "personal", "text": "Radim na MacBook Pro M3 sa 36 GB RAM-a; veliki fajlovi idu na eksterni disk /Volumes/DATA"},
    {"days_ago": 44, "kind": "fact", "scope": "personal", "text": "My editor is Neovim with LazyVim; for C++ I sometimes use CLion"},
    {"days_ago": 42, "kind": "preference", "scope": "personal", "text": "Ne volim da se commit radi bez mog odobrenja"},
    {"days_ago": 41, "kind": "fact", "scope": "personal", "text": "Vremenska zona korisnika je Europe/Belgrade"},
    {"days_ago": 39, "kind": "preference", "scope": "personal", "text": "For Python I use uv, never pip install into the system interpreter"},
]
# people and servers (entities are recognized from e-mails, user@host and ssh aliases)
M += [
    {"days_ago": 37, "kind": "fact", "text": "Marko Petrović (marko@flashworks-demo.com) održava CAN drajver i odobrava izmene u can_filter.c"},
    {"days_ago": 36, "kind": "fact", "text": "Jelena Ilić (jelena@flashworks-demo.com) radi knjigovodstvo i dobija mesečni izvoz faktura"},
    {"days_ago": 34, "kind": "procedure", "text": "Build servera prodavnice: ssh deploy@203.0.113.50, pa make release u /srv/shop"},
    {"days_ago": 33, "kind": "fact", "text": "Test ECU klupa je na buildbox (builder@192.168.1.136), adapter PCAN-USB na kanalu 1"},
    {"days_ago": 31, "kind": "fact", "text": "Dobavljač štampanih ploča je pcbfab-demo.com, kontakt sales@pcbfab-demo.com, rok izrade 10 dana"},
    {"days_ago": 29, "kind": "procedure", "text": "Release firmvera: tag vX.Y.Z, make -C fw sign, pa upload na updates.flashworks-demo.com"},
]
# a fact that changed (the old one must not win)
M += [
    {"days_ago": 47, "kind": "fact", "text": "Produkcioni server prodavnice je na Hetzner CX22"},
    {"days_ago": 8, "kind": "fact", "text": "Produkcioni server prodavnice je na Hetzner CX32", "supersedes_text": "Produkcioni server prodavnice je na Hetzner CX22"},
    {"days_ago": 46, "kind": "decision", "text": "Podrazumevani jezik prodavnice je engleski", "rationale": "prvi kupci su bili iz Nemačke"},
    {"days_ago": 4, "kind": "decision", "text": "Podrazumevani jezik prodavnice je srpski", "rationale": "90% porudžbina dolazi iz Srbije", "supersedes_text": "Podrazumevani jezik prodavnice je engleski"},
]

Q = d["questions"]
def q(kind, query, expect=None, **kw):
    x = {"kind": kind, "query": query}
    if expect is None:
        x["expect_none"] = True
    else:
        x["expect"] = expect
    x.update(kw)
    Q.append(x)

# English questions about Serbian knowledge
for query, exp in [
    ("why did we switch firmware signing to Ed25519", "Ed25519"),
    ("what is the firmware upload block size over USB", "4096"),
    ("why are cart prices shown including VAT", "sa PDV-om"),
    ("how long until an inactive shop customer is logged out", "30 minuta"),
    ("how many times do we retry a firmware upload", "3 pokušaja"),
    ("why don't we retry card payments automatically", "dvostruka naplata"),
    ("what speed does the CAN bus run at", "500 kbit"),
    ("where are web shop sessions stored", "tabela sessions"),
    ("what baud rate does the serial port use", "115200"),
    ("how are invoice numbers formatted", "GGGG-NNNNN"),
    ("what happens after too many failed logins", "15 minuta"),
    ("what is the maximum firmware image size", "960 KB"),
    ("why did the upload fail at 87 percent", "watchdog"),
    ("what went wrong when we tried DMA for USB receive", "DMA"),
    ("why was the license e-mail sent twice", "idempotentnog"),
    ("which checksum protects single CAN frames", "CRC16"),
    ("how are prices stored in the database", "centima"),
    ("when is cancelling an order allowed", "pre izdavanja fakture"),
]:
    q("crosslingual", query, exp)
# Serbian questions about English knowledge
for query, exp in [
    ("kakve odgovore korisnik voli", "short answers"),
    ("koji editor koristim", "Neovim"),
    ("kako instaliram python pakete", "uv"),
]:
    q("crosslingual", query, exp)

# personal
for query, exp in [
    ("na kom jeziku da odgovaram", "srpskom"),
    ("what laptop does the user have", "MacBook Pro M3"),
    ("gde idu veliki fajlovi", "/Volumes/DATA"),
    ("can I commit without asking", "odobrenja"),
    ("koja je moja vremenska zona", "Europe/Belgrade"),
    ("which editor do I use for C++", "CLion"),
    ("pip install u sistemski python", "uv"),
]:
    q("personal", query, exp)

# people and servers
for query, exp in [
    ("ko održava CAN drajver", "Marko"),
    ("who approves changes to can_filter.c", "Marko"),
    ("Markov mejl", "marko@flashworks-demo.com"),
    ("kome šaljem izvoz faktura", "Jelena"),
    ("how do I deploy the shop server", "deploy@203.0.113.50"),
    ("gde je test klupa za ECU", "buildbox"),
    ("which CAN adapter is on the test bench", "PCAN-USB"),
    ("ko pravi štampane ploče", "pcbfab-demo.com"),
    ("koliko traje izrada ploča", "10 dana"),
    ("how do we release firmware", "make -C fw sign"),
]:
    q("entity", query, exp)

# a time window named in the question (only that window counts)
for query, exp, stale in [
    ("šta smo odlučili o cenama u korpi u poslednjih 10 dana", "sa PDV-om", "bez PDV-a"),
    ("what did we decide about the upload block size in the last 7 days", "4096", "256 bajtova"),
    ("koji jezik prodavnice smo izabrali u poslednjih 5 dana", "srpski", "engleski"),
    ("what did we try in the last 9 days", "bcrypt", None),
    ("šta je pošlo naopako u poslednjih 4 dana", "dva puta", None),
]:
    x = {}
    if stale:
        x["stale"] = stale
    q("period", query, exp, **x)

# updated facts: the current version must come first
for query, exp, stale in [
    ("na kom serveru je produkcija prodavnice", "CX32", "CX22"),
    ("which Hetzner plan runs the shop", "CX32", "CX22"),
    ("podrazumevani jezik prodavnice", "srpski", "je engleski"),
    ("default shop language", "srpski", "je engleski"),
    ("how is firmware signed", "Ed25519", "RSA-2048"),
    ("kakav je licencni ključ", "JWT", "UUID v4"),
]:
    q("updated", query, exp, stale=stale)

# code found by description only
for query, exp in [
    ("where do we jump from the bootloader into the application", "boot/bootloader.c"),
    ("where do we erase a flash sector", "flash/flash_drv.c"),
    ("where is the hex file parsed", "HexParser.cpp"),
    ("where is a product added to the shopping cart", "cart/CartStore.ts"),
    ("gde se izdaje faktura", "InvoiceService.php"),
    ("where are passwords hashed", "Models/User.php"),
    ("where does the client refresh the auth token", "api/auth.ts"),
    ("gde se kupcu vraća novac", "PaymentGateway.php"),
    ("where is the circular buffer implemented", "ringbuf.c"),
    ("where do we sign the firmware image", "signing.py"),
]:
    q("paraphrase2", query, exp)

# plausible questions with no answer
for query in [
    "who maintains the iOS app",
    "ko je zadužen za Android aplikaciju",
    "what is my dog's name",
    "koja je moja omiljena boja",
    "why did we choose Kafka for events",
    "where is the GraphQL resolver for orders",
    "how do we deploy to AWS Lambda",
    "šta smo odlučili o dark mode-u",
    "which Bluetooth chip does the board use",
    "gde je Terraform konfiguracija",
    "what is the Stripe webhook secret rotation policy",
    "ko je Petar Jovanović",
]:
    q("negative2", query)

# held-out v2 (written 2026-12-14 after the original 14 held-out questions had been looked at while
# debugging; these were written before the first run and are never used to tune anything)
for query, expect in [
    ("kada klijent obnavlja pristupni token", "60 sekundi"),
    ("where is the login lockout implemented", "RateLimiter.php"),
    ("koliko dugo traje blokada naloga", "15 minuta"),
    ("u kom fajlu se računa kontrolna suma celog firmvera", "crc32.c"),
    ("where do we keep the shopping cart contents", "CartStore.ts"),
    ("zašto ne koristimo kompresiju firmvera", "LZ4"),
    ("kojom brzinom radi serijski port", "115200"),
    ("how long can a firmware upload take before it times out", "30 sekundi"),
    ("ko nam pravi pločice", "pcbfab-demo.com"),
    ("gde se čita privatni ključ za potpis", "keystore.py"),
    ("how big does the log file get before it rotates", "5 MB"),
    ("kojim alatom instaliram python pakete", "uv"),
    ("why did the uds unlock fail", "endianness"),
    ("gde se proverava da li porudžbina sme da se otkaže", "OrderService.php"),
    ("koliko traje izrada pločica", "10 dana"),
    ("where is the jump into the application done", "bootloader.c"),
]:
    q("heldout2", query, expect)

# held-out v3 (written 2026-12-14 after the fixes prompted by held-out v2's misses — leading question word,
# diminutives, "where" → the file a fact names, "when/how long" → a time span; written before the first run)
for query, expect in [
    ("gde se proverava CRC pojedinačnog CAN okvira", "crc16.c"),
    ("koliko čekamo na download pre odustajanja", "120 sekundi"),
    ("where is the session timeout of the web shop configured", "30 minuta"),
    ("zašto se cene čuvaju kao celi brojevi", "centima"),
    ("u kom fajlu je limit pokušaja za upload", "upload.py"),
    ("who keeps the accounting books", "Jelena"),
    ("kojom brzinom radi CAN na svim ECU", "500 kbit"),
    ("gde se upisuju logovi aplikacije", "Logger.cpp"),
    ("why are passwords hashed with cost 12", "bcrypt"),
    ("kada se izdaje faktura u odnosu na otkazivanje", "pre izdavanja"),
    ("where is the empty cart total bug", "CartStore.ts"),
    ("koji je najveći dozvoljeni firmver", "960 KB"),
    ("gde stoji kod za lozinke korisnika", "User.php"),
    ("na kom serveru je ECU klupa", "192.168.1.136"),
    ("how long is a license key valid", "12 meseci"),
    ("gde se parsiraju hex fajlovi", "HexParser.cpp"),
]:
    q("heldout3", query, expect)

# held-out v4 (written 2026-12-14 after the fixes prompted by held-out v3 — "who" answer type, -ovi/-evi plurals,
# synonyms through the English pivot; written before the first run, never edited)
for query, expect in [
    ("ko odobrava izmene CAN filtera", "Marko"),
    ("koliko bajtova ide u jedan blok preko USB-a", "4096"),
    ("where is the payment webhook signature checked", "PaymentGateway.php"),
    ("zašto je DMA izbačen iz USB prijema", "2 Mbaud"),
    ("u kom fajlu se pravi licencni ključ", "LicenseService.php"),
    ("koja je vremenska zona", "Europe/Belgrade"),
    ("gde se resetuje watchdog", "watchdog.c"),
    ("how are prices stored", "centima"),
    ("kada se osvežava token pre isteka", "60 sekundi"),
    ("which editor do I use", "Neovim"),
    ("gde su testovi za potpisivanje", "test_signing.py"),
    ("zašto upload puca na 87 posto", "watchdog"),
    ("kako se zove server za build prodavnice", "203.0.113.50"),
    ("gde se čuva lista želja", "WishlistStore.ts"),
    ("what is the baud rate of the serial port", "115200"),
    ("ko dobija mesečni izvoz faktura", "Jelena"),
]:
    q("heldout4", query, expect)

# held-out v5 (written 2026-12-14 after held-out v4 had no misses; deliberately harder — paraphrases with few shared
# words; written before the first run, never edited)
for query, expect in [
    ("zašto ne nudimo PayPal", "4,5%"),
    ("na kom računaru radim", "MacBook"),
    ("gde se proverava da je fajl za flešovanje ispravan", "crc32.c"),
    ("koliko puta ponavljamo slanje mejla", "5 pokušaja"),
    ("what happens to the hash cost for user passwords", "cost 12"),
    ("gde se obrađuje SREC format", "SrecParser.cpp"),
    ("zašto ključ za potpis nije u gitu", "HSM"),
    ("kako ide izdavanje nove verzije firmvera", "make -C fw sign"),
    ("which hosting plan does the shop run on now", "CX32"),
    ("da li smem automatski da ponovim naplatu", "nikad"),
    ("gde se otvara serijska veza", "SerialPort.cpp"),
    ("zašto se korpa ne čuva na serveru", "localStorage"),
    ("which language does the store show by default", "srpski"),
    ("kome javljam promene u CAN drajveru", "Marko"),
    ("gde se šalje mejl sa licencom", "Mailer.php"),
    ("kako se računa CRC za jedan okvir", "CRC16"),
]:
    q("heldout5", query, expect)

# held-out v6 (written 2026-12-14 to choose between two embedding models; paraphrases that share as few words
# with the answer as possible; written before the first run of either model, never edited)
for query, expect in [
    ("which machine do I code on", "MacBook"),
    ("where does the bookkeeper's data come from", "Jelena"),
    ("koji provajder hostuje prodavnicu", "Hetzner"),
    ("what do customers see when they pay, VAT included or not", "PDV"),
    ("u kojoj valuti držimo iznose", "EUR"),
    ("what stops brute force on the login", "blokada"),
    ("why was the firmware not shrunk before sending", "RAM"),
    ("kome se obraćam za pcb narudžbine", "sales@pcbfab-demo.com"),
    ("how do we make sure an old device still boots new firmware", "BOOT_MAGIC"),
    ("šta je bio problem sa duplim mejlovima", "idempotentnog"),
    ("which test rig has the CAN adapter", "PCAN-USB"),
    ("how strong is the password hashing", "cost 12"),
    ("gde živi stanje korpe između poseta", "localStorage"),
    ("what is the cadence of the accounting export", "mesečni"),
    ("koja je veza sa uređajem preko USB-a i zašto ne DMA", "2 Mbaud"),
    ("in which part of the world is the user", "Europe/Belgrade"),
]:
    q("heldout6", query, expect)

json.dump(d, open(os.path.join(here, "dataset-v3.json"), "w"), ensure_ascii=False, indent=1)
print(len(Q), "questions,", len(M), "memories")
