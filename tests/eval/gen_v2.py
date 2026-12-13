#!/usr/bin/env python3
"""Generates tests/eval/dataset-v2.json (firmware flasher + web shop fixture)."""
import json, sys

F = {}
OTHER = {}

# ---------------- C firmware ----------------
F["fw/boot/bootloader.h"] = """#ifndef BOOTLOADER_H
#define BOOTLOADER_H
#include <stdint.h>
#define BOOT_MAGIC 0xB007C0DE
#define BOOT_WAIT_MS 500
int boot_verify_image(const uint8_t *img, uint32_t len);
void boot_jump_to_app(uint32_t addr);
#endif
"""
F["fw/boot/bootloader.c"] = """#include "bootloader.h"
#include "../util/crc32.h"

/* Image header starts with BOOT_MAGIC, followed by length and crc. */
int boot_verify_image(const uint8_t *img, uint32_t len) {
    const uint32_t *hdr = (const uint32_t *)img;
    if (hdr[0] != BOOT_MAGIC) return -1;
    if (hdr[1] != len) return -2;
    return crc32_update(0, img + 12, len - 12) == hdr[2] ? 0 : -3;
}

void boot_jump_to_app(uint32_t addr) {
    void (*entry)(void) = (void (*)(void))addr;
    entry();
}
"""
F["fw/flash/flash_drv.h"] = """#ifndef FLASH_DRV_H
#define FLASH_DRV_H
#include <stdint.h>
#define FLASH_PAGE_SIZE 256
int flash_erase_sector(int sector);
int flash_write_page(uint32_t addr, const uint8_t *data, int len);
int flash_read_page(uint32_t addr, uint8_t *out, int len);
#endif
"""
F["fw/flash/flash_drv.c"] = """#include "flash_drv.h"
#include "../power/watchdog.h"

#define FLASH_KEY1 0x45670123
#define FLASH_KEY2 0xCDEF89AB

static void flash_unlock(void) {
    FLASH->KEYR = FLASH_KEY1;
    FLASH->KEYR = FLASH_KEY2;
}

/* Erasing a 128 KB sector takes up to 2 s; kick the watchdog while we wait. */
int flash_erase_sector(int sector) {
    flash_unlock();
    FLASH->CR = (sector << 3) | 2;
    while (FLASH->SR & 1) {
        watchdog_kick();
    }
    return 0;
}

int flash_write_page(uint32_t addr, const uint8_t *data, int len) {
    if (addr % FLASH_PAGE_SIZE) return -1; /* page not aligned */
    for (int i = 0; i < len; i++) *(volatile uint8_t *)(addr + i) = data[i];
    return len;
}

int flash_read_page(uint32_t addr, uint8_t *out, int len) {
    for (int i = 0; i < len; i++) out[i] = *(const uint8_t *)(addr + i);
    return len;
}
"""
F["fw/tests/mocks/flash_mock.c"] = """#include "../../flash/flash_drv.h"
#include <string.h>

/* Host-side mock of the flash driver used by unit tests. */
static uint8_t fake_flash[1 << 20];

int flash_erase_sector(int sector) {
    memset(fake_flash + sector * 4096, 0xFF, 4096);
    return 0;
}

int flash_write_page(uint32_t addr, const uint8_t *data, int len) {
    memcpy(fake_flash + addr, data, len);
    return len;
}
"""
F["fw/tests/test_flash_drv.c"] = """#include "../flash/flash_drv.h"
#include "unity.h"

void test_flash_erase_sector_returns_zero(void) {
    TEST_ASSERT_EQUAL(0, flash_erase_sector(3));
}

void test_flash_write_page_rejects_unaligned(void) {
    uint8_t buf[16] = {0};
    TEST_ASSERT_EQUAL(-1, flash_write_page(0x1001, buf, 16));
}
"""
F["fw/can/can_tp.c"] = """#include "can_tp.h"

#define CAN_TP_FLOW_CTRL 0x30
#define N_BS_TIMEOUT_MS 1000

/* ISO-TP: single frames up to 7 bytes, otherwise first frame + consecutive frames. */
int can_tp_send_frame(uint32_t id, const uint8_t *data, int len) {
    if (len <= 7) return can_send_single(id, data, len);
    return can_send_multi(id, data, len, N_BS_TIMEOUT_MS);
}

int can_tp_recv_frame(uint32_t id, uint8_t *out, int max) {
    int n = can_wait(id, out, max, N_BS_TIMEOUT_MS);
    if (n > 7) can_send_raw(id, (uint8_t[]){CAN_TP_FLOW_CTRL, 0, 0}, 3);
    return n;
}
"""
F["fw/can/can_filter.c"] = """#include "can_filter.h"

#define CAN_ID_TESTER 0x7E0
#define CAN_ID_ECU 0x7E8

/* Accept only diagnostic responses from the engine ECU. */
int can_filter_accept(uint32_t id) {
    return id == CAN_ID_ECU || id == CAN_ID_TESTER;
}

void can_filter_set_bitrate(int kbit) {
    CAN->BTR = bitrate_to_btr(kbit);
}
"""
F["fw/uds/uds_session.c"] = """#include "uds.h"

/* DiagnosticSessionControl 0x10, programmingSession 0x02 */
int uds_enter_programming_session(void) {
    uint8_t req[] = {0x10, 0x02};
    return uds_request(req, 2);
}

static uint32_t seed_to_key(uint32_t seed) {
    return ((seed << 5) | (seed >> 27)) ^ 0x5A3C9E71;
}

int uds_security_unlock(void) {
    uint32_t seed = uds_request_seed();
    return uds_send_key(seed_to_key(seed));
}
"""
F["fw/uds/uds_transfer.c"] = """#include "uds.h"

int uds_request_download(uint32_t addr, uint32_t size) {
    uint8_t req[11] = {0x34, 0x00, 0x44};
    put_be32(req + 3, addr);
    put_be32(req + 7, size);
    return uds_request(req, 11);
}

int uds_transfer_data(uint8_t seq, const uint8_t *block, int len) {
    int rc = uds_request_block(0x36, seq, block, len);
    if (rc == 0x78) {
        log_info("NRC 0x78 response pending");
        rc = uds_wait_final();
    }
    return rc;
}

int uds_retry_transfer(uint8_t seq, const uint8_t *block, int len, int attempts) {
    while (attempts-- > 0) {
        if (uds_transfer_data(seq, block, len) == 0) return 0;
    }
    return -1;
}

int uds_transfer_exit(void) {
    uint8_t req[] = {0x37};
    return uds_request(req, 1);
}
"""
F["fw/util/crc32.c"] = """#include "crc32.h"

#define CRC32_POLY 0xEDB88320

uint32_t crc32_update(uint32_t crc, const uint8_t *data, uint32_t len) {
    crc = ~crc;
    while (len--) {
        crc ^= *data++;
        for (int k = 0; k < 8; k++) crc = (crc >> 1) ^ (CRC32_POLY & -(crc & 1));
    }
    return ~crc;
}
"""
F["fw/util/crc32.h"] = """#include <stdint.h>
uint32_t crc32_update(uint32_t crc, const uint8_t *data, uint32_t len);
"""
F["fw/util/crc16.c"] = """#include <stdint.h>

/* CRC-16/CCITT-FALSE, polynomial 0x1021, used per CAN frame. */
uint16_t crc16_ccitt(const uint8_t *data, int len) {
    uint16_t crc = 0xFFFF;
    while (len--) {
        crc ^= (uint16_t)(*data++) << 8;
        for (int k = 0; k < 8; k++) crc = (crc & 0x8000) ? (crc << 1) ^ 0x1021 : crc << 1;
    }
    return crc;
}
"""
F["fw/util/ringbuf.c"] = """#include "ringbuf.h"

/* Lock-free single-producer single-consumer ring buffer for the USB receive path. */
int ringbuf_push(ringbuf_t *rb, uint8_t b) {
    uint16_t next = (rb->head + 1) % rb->size;
    if (next == rb->tail) return -1;
    rb->buf[rb->head] = b;
    rb->head = next;
    return 0;
}

int ringbuf_pop(ringbuf_t *rb, uint8_t *out) {
    if (rb->head == rb->tail) return -1;
    *out = rb->buf[rb->tail];
    rb->tail = (rb->tail + 1) % rb->size;
    return 0;
}
"""
F["fw/usb/usb_cdc.c"] = """#include "usb_cdc.h"
#include "../util/ringbuf.h"

#define USB_VID 0x1209
#define USB_PID 0x4D46

static ringbuf_t rx;

int usb_cdc_write(const uint8_t *data, int len) {
    return usbd_ep_write(0x81, data, len);
}

int usb_cdc_read(uint8_t *out, int max) {
    int n = 0;
    while (n < max && ringbuf_pop(&rx, &out[n]) == 0) n++;
    return n;
}

void usb_cdc_rx_irq(uint8_t b) {
    ringbuf_push(&rx, b);
}
"""
F["fw/power/watchdog.c"] = """#include "watchdog.h"

#define WDG_RELOAD_KEY 0xAAAA
#define WDG_PERIOD_MS 800

void watchdog_init(void) {
    IWDG->KR = 0xCCCC;
    IWDG->RLR = WDG_PERIOD_MS * 40 / 32;
}

void watchdog_kick(void) {
    IWDG->KR = WDG_RELOAD_KEY;
}
"""
F["fw/power/watchdog.h"] = """void watchdog_init(void);
void watchdog_kick(void);
"""
F["fw/tests/test_crc32.c"] = """#include "../util/crc32.h"
#include "unity.h"

void test_crc32_update_known_vector(void) {
    TEST_ASSERT_EQUAL_HEX32(0xCBF43926, crc32_update(0, (const uint8_t *)"123456789", 9));
}
"""
F["fw/Makefile"] = """CC = arm-none-eabi-gcc
CFLAGS = -Os -mcpu=cortex-m4 -Wall

all: firmware.elf

test:
\t$(MAKE) -C tests run

firmware.elf: boot/bootloader.o flash/flash_drv.o can/can_tp.o uds/uds_session.o uds/uds_transfer.o
\t$(CC) $(CFLAGS) -T stm32.ld -o $@ $^
"""

# ---------------- C++ desktop core ----------------
F["core/include/FlashSession.h"] = """#pragma once
#include <string>

class Transport;

class FlashSession {
public:
    explicit FlashSession(Transport& t);
    bool start(const std::string& imagePath);
    void abort();
    bool verify();
private:
    Transport& transport_;
    bool active_ = false;
};
"""
F["core/src/FlashSession.cpp"] = """#include "FlashSession.h"
#include "Transport.h"
#include "RetryPolicy.h"

FlashSession::FlashSession(Transport& t) : transport_(t) {}

bool FlashSession::start(const std::string& imagePath) {
    active_ = transport_.enterProgramming();
    return active_ && transport_.sendImage(imagePath, RetryPolicy::forUpload());
}

void FlashSession::abort() {
    if (active_) transport_.sendReset();
    active_ = false;
}

bool FlashSession::verify() {
    return transport_.readCrc() == transport_.expectedCrc();
}
"""
F["core/src/DownloadSession.cpp"] = """#include "DownloadSession.h"
#include "Transport.h"

// Reads the whole flash back from the ECU (dump for backup).
bool DownloadSession::start(const std::string& outPath) {
    active_ = transport_.enterExtended();
    return active_ && transport_.readImage(outPath, 4 * 1024 * 1024);
}

void DownloadSession::abort() {
    active_ = false;
    transport_.closeFile();
}
"""
F["core/src/Transport.cpp"] = """#include "Transport.h"
#include "SerialPort.h"

namespace transport {

int open_port(const std::string& name, int baud) {
    return SerialPort::instance().open(name, baud) ? 0 : -1;
}

int send_frame(const std::vector<uint8_t>& frame) {
    return SerialPort::instance().write(frame.data(), frame.size());
}

int recv_frame(std::vector<uint8_t>& frame, int timeoutMs) {
    return SerialPort::instance().read(frame, timeoutMs);
}

}  // namespace transport
"""
F["core/src/SerialPort.cpp"] = """#include "SerialPort.h"
#include <stdexcept>

bool SerialPort::open(const std::string& name, int baud) {
    fd_ = ::open(name.c_str(), O_RDWR | O_NOCTTY);
    if (fd_ < 0 && errno == EBUSY) throw std::runtime_error("port busy: retry later");
    return fd_ >= 0 && configure(baud, 8, 'N', 1);
}

int SerialPort::write(const uint8_t* data, size_t len) {
    return static_cast<int>(::write(fd_, data, len));
}

void SerialPort::close() {
    if (fd_ >= 0) ::close(fd_);
    fd_ = -1;
}
"""
F["core/src/HexParser.cpp"] = """#include "HexParser.h"
#include <stdexcept>

class HexParser {
public:
    // Intel HEX: ":LLAAAATT<data>CC"
    Record parseLine(const std::string& line, int lineNo) {
        Record r = decode(line);
        if (checksum(r) != r.cc) throw std::runtime_error("invalid record checksum at line " + std::to_string(lineNo));
        return r;
    }

    uint8_t checksum(const Record& r) {
        uint8_t sum = r.len + (r.addr >> 8) + (r.addr & 0xFF) + r.type;
        for (auto b : r.data) sum += b;
        return static_cast<uint8_t>(~sum + 1);
    }
};
"""
F["core/src/SrecParser.cpp"] = """#include "SrecParser.h"
#include <stdexcept>

class SrecParser {
public:
    // Motorola S-record: "S1LLAAAA<data>CC"
    Record parseLine(const std::string& line, int lineNo) {
        Record r = decode(line);
        if (checksum(r) != r.cc) throw std::runtime_error("invalid srec checksum");
        return r;
    }

    uint8_t checksum(const Record& r) {
        uint8_t sum = r.len;
        for (auto b : r.data) sum += b;
        return static_cast<uint8_t>(~sum);
    }
};
"""
F["core/src/RetryPolicy.cpp"] = """#include "RetryPolicy.h"
#include <algorithm>

static const int kMaxUploadRetries = 3;

RetryPolicy RetryPolicy::forUpload() {
    RetryPolicy p;
    p.upload_retry_count = kMaxUploadRetries;
    p.baseDelayMs = 200;
    return p;
}

int RetryPolicy::nextDelay(int attempt) const {
    return std::min(baseDelayMs << attempt, 5000);
}
"""
F["core/src/Logger.cpp"] = """#include "Logger.h"
#include <fstream>

static const size_t kMaxLogBytes = 5 * 1024 * 1024;

void Logger::write(Level level, const std::string& msg) {
    if (size_ > kMaxLogBytes) rotate();
    out_ << levelName(level) << " " << msg << "\\n";
    size_ += msg.size();
}

void Logger::rotate() {
    out_.close();
    std::rename(path_.c_str(), (path_ + ".1").c_str());
    out_.open(path_);
    size_ = 0;
}
"""
F["core/tests/FlashSessionTest.cpp"] = """#include "FlashSession.h"
#include "FakeTransport.h"
#include <gtest/gtest.h>

TEST(FlashSessionTest, StartThenAbortResetsDevice) {
    FakeTransport t;
    FlashSession s(t);
    ASSERT_TRUE(s.start("fw.hex"));
    s.abort();  // FlashSession::abort must send a reset
    EXPECT_EQ(1, t.resets);
}

TEST(FlashSessionTest, VerifyComparesCrc) {
    FakeTransport t;
    FlashSession s(t);
    EXPECT_TRUE(s.verify());
}
"""
F["core/CMakeLists.txt"] = """cmake_minimum_required(VERSION 3.20)
project(flasher_core CXX)
add_library(core src/FlashSession.cpp src/DownloadSession.cpp src/Transport.cpp src/SerialPort.cpp src/HexParser.cpp src/SrecParser.cpp src/RetryPolicy.cpp src/Logger.cpp)
add_executable(core_tests tests/FlashSessionTest.cpp)
"""

# ---------------- Python tools ----------------
F["tools/uploader/config.py"] = """# Shared settings for the command line uploader.
upload_retry_count = 3
DEFAULT_BAUD = 115200
UPLOAD_TIMEOUT_S = 30
DOWNLOAD_TIMEOUT_S = 120
CHUNK_SIZE_USB = 4096
CHUNK_SIZE_CAN = 1024
"""
F["tools/uploader/upload.py"] = """import time

from . import config
from .signing import verify_signature


def upload_firmware(port, image):
    if not verify_signature(image):
        raise ValueError("unsigned image")
    for offset in range(0, len(image), config.CHUNK_SIZE_USB):
        retry_upload(port, image[offset:offset + config.CHUNK_SIZE_USB])


def retry_upload(port, chunk):
    for attempt in range(config.upload_retry_count):
        try:
            return port.send(chunk, timeout=config.UPLOAD_TIMEOUT_S)
        except IOError:
            time.sleep(0.2 * (2 ** attempt))
    raise IOError("upload failed after retries")
"""
F["tools/uploader/download.py"] = """from . import config


def download_dump(port, size):
    data = bytearray()
    while len(data) < size:
        data += retry_download(port, len(data))
    return bytes(data)


def retry_download(port, offset):
    for attempt in range(2):
        try:
            return port.read_block(offset, timeout=config.DOWNLOAD_TIMEOUT_S)
        except IOError:
            continue
    raise IOError("download failed")
"""
F["tools/uploader/signing.py"] = """from nacl.signing import SigningKey, VerifyKey

SIGNATURE_LEN = 64


def sign_image(image, key: SigningKey):
    return image + key.sign(image).signature


def verify_signature(image, public_key: VerifyKey = None):
    body, sig = image[:-SIGNATURE_LEN], image[-SIGNATURE_LEN:]
    if len(sig) != SIGNATURE_LEN:
        raise ValueError("signature length mismatch")
    return public_key.verify(body, sig) is not None
"""
F["tools/uploader/keystore.py"] = """import os


def load_private_key(slot="release"):
    # The private key never touches the disk; it is fetched from the HSM by slot name.
    return _hsm().export_handle(slot)


def rotate_key(slot):
    old = load_private_key(slot)
    _hsm().generate(slot)
    return old


def _hsm():
    return __import__("pkcs11").lib(os.environ["HSM_MODULE"])
"""
F["tools/tests/test_upload.py"] = """from uploader.upload import retry_upload, upload_firmware


class FlakyPort:
    def __init__(self):
        self.calls = 0

    def send(self, chunk, timeout):
        self.calls += 1
        if self.calls < 3:
            raise IOError("nak")
        return len(chunk)


def test_retry_upload_recovers_after_two_failures():
    port = FlakyPort()
    assert retry_upload(port, b"abcd") == 4


def test_upload_firmware_rejects_unsigned():
    pass
"""
F["tools/tests/test_signing.py"] = """from uploader.signing import sign_image, verify_signature


def test_sign_image_appends_64_bytes(key):
    assert len(sign_image(b"fw", key)) == 2 + 64


def test_verify_signature_roundtrip(key):
    assert verify_signature(sign_image(b"fw", key), key.verify_key)
"""
F["tools/scripts/pack_release.py"] = """import hashlib
import json
import zipfile


def build_manifest(version, image):
    return {"version": version, "sha256": hashlib.sha256(image).hexdigest(), "size": len(image)}


def pack_release(version, image, out):
    with zipfile.ZipFile(out, "w") as z:
        z.writestr("firmware.bin", image)
        z.writestr("manifest.json", json.dumps(build_manifest(version, image)))
"""

# ---------------- TypeScript web shop frontend ----------------
F["web/src/cart/CartStore.ts"] = """import { formatPrice } from '../util/currency';

export interface CartItem { sku: string; priceCents: number; qty: number; }

export class CartStore {
  private items: CartItem[] = JSON.parse(localStorage.getItem('cart') ?? '[]');

  addItem(item: CartItem): void {
    this.items.push(item);
    this.persist();
  }

  removeItem(sku: string): void {
    this.items = this.items.filter((i) => i.sku !== sku);
    this.persist();
  }

  total(): number {
    return this.items.reduce((sum, i) => sum + i.priceCents * i.qty, 0);
  }

  private persist(): void {
    localStorage.setItem('cart', JSON.stringify(this.items));
  }
}
"""
F["web/src/cart/WishlistStore.ts"] = """import { ApiClient } from '../api/http';

export class WishlistStore {
  constructor(private api: ApiClient) {}

  addItem(sku: string): Promise<void> {
    return this.api.request('POST', '/wishlist', { sku });
  }

  removeItem(sku: string): Promise<void> {
    return this.api.request('DELETE', `/wishlist/${sku}`);
  }
}
"""
F["web/src/cart/CartStore.test.ts"] = """import { CartStore } from './CartStore';

describe('CartStore', () => {
  it('addItem then removeItem leaves an empty cart', () => {
    const store = new CartStore();
    store.addItem({ sku: 'MF-1', priceCents: 4900, qty: 1 });
    store.removeItem('MF-1');
    expect(store.total()).toBe(0);
  });
});
"""
F["web/src/api/http.ts"] = """export class ApiClient {
  private token = '';
  private expiresAt = 0;

  async request(method: string, url: string, body?: unknown): Promise<any> {
    if (Date.now() > this.expiresAt - 60_000) await this.refreshToken();
    const res = await fetch(url, { method, body: JSON.stringify(body), headers: { Authorization: `Bearer ${this.token}` } });
    return res.json();
  }

  async refreshToken(): Promise<void> {
    const res = await fetch('/api/token/refresh', { method: 'POST' });
    const json = await res.json();
    this.token = json.token;
    this.expiresAt = json.expiresAt;
  }
}
"""
F["web/src/api/auth.ts"] = """import { ApiClient } from './http';

export async function login(api: ApiClient, email: string, password: string): Promise<boolean> {
  const res = await api.request('POST', '/api/login', { email, password });
  return res.ok === true;
}

export async function logout(api: ApiClient): Promise<void> {
  await api.request('POST', '/api/logout');
}

export async function refreshSession(api: ApiClient): Promise<void> {
  const res = await api.request('POST', '/api/session/refresh');
  if (!res.ok) throw new Error('Sesija je istekla, prijavite se ponovo');
}
"""
F["web/src/checkout/PaymentForm.ts"] = """import { ApiClient } from '../api/http';

export function validateCard(number: string): boolean {
  let sum = 0;
  for (let i = 0; i < number.length; i++) {
    let d = Number(number[number.length - 1 - i]);
    if (i % 2 === 1) d = d * 2 > 9 ? d * 2 - 9 : d * 2;
    sum += d;
  }
  return sum % 10 === 0;
}

export async function submitPayment(api: ApiClient, orderId: number, cardToken: string): Promise<string> {
  const res = await api.request('POST', `/api/orders/${orderId}/pay`, { cardToken });
  return res.status;
}
"""
F["web/src/firmware/DownloadPage.ts"] = """import { ApiClient } from '../api/http';

export async function renderDownloadList(api: ApiClient, root: HTMLElement): Promise<void> {
  const files = await api.request('GET', '/api/firmware');
  root.innerHTML = files.map((f: any) => `<li>${f.name} (${f.version})</li>`).join('');
}

export async function requestLicense(api: ApiClient, sku: string): Promise<string> {
  const res = await api.request('POST', '/api/licenses', { sku });
  return res.key;
}
"""
F["web/src/util/currency.ts"] = """export type Currency = 'EUR' | 'RSD';

const RATES: Record<Currency, number> = { EUR: 1, RSD: 117.2 };

export function formatPrice(cents: number, currency: Currency): string {
  return (cents / 100).toFixed(2) + ' ' + currency;
}

export function convertCurrency(cents: number, from: Currency, to: Currency): number {
  return Math.round((cents / RATES[from]) * RATES[to]);
}
"""
F["web/src/i18n/sr.ts"] = """export const sr = {
  cartEmpty: 'Korpa je prazna',
  checkout: 'Završi kupovinu',
  licenseSent: 'Licenca je poslata na vašu adresu',
  downloadFirmware: 'Preuzmi firmver',
};
"""

# ---------------- PHP shop backend ----------------
F["shop/app/Services/OrderService.php"] = """<?php
namespace App\\Services;

class OrderService {
    public function createOrder($user, array $items) {
        return Order::create(['user_id' => $user->id, 'total' => $this->calculateTotal($items), 'status' => 'new']);
    }

    public function cancelOrder($order) {
        if ($order->invoice_no !== null) {
            throw new \\RuntimeException('Order already invoiced');
        }
        $order->status = 'cancelled';
        return $order->save();
    }

    public function calculateTotal(array $items) {
        $total = 0;
        foreach ($items as $item) {
            $total += $item['price_cents'] * $item['qty'];
        }
        return $total;
    }
}
"""
F["shop/app/Services/InvoiceService.php"] = """<?php
namespace App\\Services;

class InvoiceService {
    public function issueInvoice($order) {
        $no = date('Y') . '-' . str_pad((string) $this->nextNumber(), 5, '0', STR_PAD_LEFT);
        return Invoice::create(['order_id' => $order->id, 'invoice_no' => $no, 'total' => $this->calculateTotal($order)]);
    }

    public function cancelInvoice($invoice) {
        $invoice->status = 'void';
        return $invoice->save();
    }

    public function calculateTotal($order) {
        return (int) round($order->total * 1.20);
    }

    private function nextNumber() {
        return Invoice::whereYear('created_at', date('Y'))->count() + 1;
    }
}
"""
F["shop/app/Services/LicenseService.php"] = """<?php
namespace App\\Services;

use Firebase\\JWT\\JWT;

class LicenseService {
    public function generateLicenseKey($user, $sku) {
        return JWT::encode(['sub' => $user->id, 'sku' => $sku, 'exp' => strtotime('+12 months')], config('shop.license_key'), 'EdDSA');
    }

    public function validateLicense($key) {
        return JWT::decode($key, config('shop.license_pub'));
    }

    public function revokeLicense($key) {
        return RevokedLicense::create(['key_hash' => hash('sha256', $key)]);
    }
}
"""
F["shop/app/Services/PaymentGateway.php"] = """<?php
namespace App\\Services;

class PaymentGateway {
    public function charge($order, $cardToken) {
        return $this->post('/charges', ['amount' => $order->total, 'source' => $cardToken]);
    }

    public function refund($order) {
        return $this->post('/refunds', ['charge' => $order->charge_id]);
    }

    public function verifyWebhookSignature($rawBody, $header) {
        $computed = hash_hmac('sha256', $rawBody, config('shop.webhook_secret'));
        if (!hash_equals($computed, $header)) {
            throw new \\RuntimeException('Webhook signature mismatch');
        }
        return true;
    }
}
"""
F["shop/app/Services/Mailer.php"] = """<?php
namespace App\\Services;

class Mailer {
    public function sendOrderConfirmation($order) {
        return Queue::push('mail', ['to' => $order->user->email, 'template' => 'order_confirmation']);
    }

    public function sendLicenseEmail($user, $licenseKey) {
        return Queue::push('mail', ['to' => $user->email, 'template' => 'license', 'key' => $licenseKey]);
    }
}
"""
F["shop/app/Http/RateLimiter.php"] = """<?php
namespace App\\Http;

class RateLimiter {
    const MAX_LOGIN_ATTEMPTS = 5;
    const LOCKOUT_MINUTES = 15;

    public function tooManyAttempts($email) {
        return Cache::get('login_fail:' . $email, 0) >= self::MAX_LOGIN_ATTEMPTS;
    }

    public function recordFailure($email) {
        Cache::increment('login_fail:' . $email, 1, self::LOCKOUT_MINUTES * 60);
    }
}
"""
F["shop/app/Models/User.php"] = """<?php
namespace App\\Models;

class User {
    public function hashPassword($plain) {
        return password_hash($plain, PASSWORD_BCRYPT, ['cost' => 12]);
    }

    public function verifyPassword($plain) {
        return password_verify($plain, $this->password_hash);
    }
}
"""
F["shop/tests/OrderServiceTest.php"] = """<?php
use App\\Services\\OrderService;

class OrderServiceTest extends TestCase {
    public function testCancelOrderFailsAfterInvoice() {
        $service = new OrderService();
        $order = $this->invoicedOrder();
        $this->expectException(RuntimeException::class);
        $service->cancelOrder($order);
    }

    public function testCalculateTotalSumsItems() {
        $service = new OrderService();
        $this->assertSame(300, $service->calculateTotal([['price_cents' => 100, 'qty' => 3]]));
    }
}
"""
F["shop/config/shop.php"] = """<?php
return [
    'currency' => 'EUR',
    'vat_percent' => 20,
    'session_driver' => 'database',
    'session_lifetime_minutes' => 30,
    'webhook_secret' => env('WEBHOOK_SECRET'),
];
"""

# ---------------- docs ----------------
F["docs/PROTOCOL.md"] = """# Flash protocol

1. Tester opens the programming session (UDS 0x10 0x02) and unlocks security access.
2. Each block is sent with TransferData; the ECU may answer "response pending" while it erases.
3. After the last block the tester requests the checksum and compares it with the image.

Frames use ISO-TP over CAN at 500 kbit/s. The USB adapter tunnels the same frames over CDC.
"""
F["docs/RELEASE.md"] = """# Release procedure

- Build the firmware with `make -C fw all` and the desktop core with CMake.
- Sign the image on the release machine; the signing key stays in the HSM.
- Run `tools/scripts/pack_release.py` to produce the zip with the manifest.
- Publish the zip to the web shop download page.
"""
F["docs/SHOP.md"] = """# Web shop

The storefront is a TypeScript single page app; the backend is PHP.
Orders become invoices once payment is confirmed by the gateway webhook.
A license is generated per order line and mailed to the customer.
"""
F["README.md"] = """# MotoTune flasher

Firmware (`fw/`), desktop core (`core/`), command line tools (`tools/`) and the web shop (`web/`, `shop/`).
"""

# ---------------- files that exist only in the `other` worktree ----------------
OTHER["tools/uploader/upload_exp.py"] = """# Experimental uploader kept on the `other` branch only.
def retry_upload(port, chunk):
    while True:
        try:
            return port.send(chunk, timeout=5)
        except IOError:
            pass
"""
OTHER["shop/app/Legacy/OrderService.php"] = """<?php
namespace App\\Legacy;

class OrderService {
    public function createOrder($user, array $items) {
        return EventStore::append('order_created', ['user' => $user->id, 'items' => $items]);
    }
}
"""

M = []
def mem(days, kind, text, why=None, alts=None, paths=None, sup=None, wt=None):
    m = {"days_ago": days, "kind": kind, "text": text}
    if why: m["rationale"] = why
    if alts: m["alternatives"] = alts
    if paths: m["paths"] = paths
    if sup: m["supersedes_text"] = sup
    if wt: m["worktree"] = wt
    M.append(m)

# superseded chains (ordered oldest → newest)
mem(40, "decision", "Veličina bloka za upload firmvera je 256 bajtova", "stari bootloader ima prijemni bafer od 256 B")
mem(38, "decision", "Firmver se potpisuje RSA-2048 ključem", "biblioteka je već bila u projektu")
mem(35, "decision", "Licencni ključ je UUID v4", "najjednostavnije generisanje na serveru")
mem(30, "decision", "Sesije web prodavnice čuvaju se u fajlovima na disku", "podrazumevana postavka okvira")
mem(28, "decision", "Cene u korpi prikazuju se bez PDV-a", "prvobitni dizajn za pravna lica")
mem(22, "decision", "Veličina bloka za upload firmvera je 1024 bajta", "bootloader v2 prima veće blokove pa je prenos tri puta brži", sup="Veličina bloka za upload firmvera je 256 bajtova")
mem(18, "decision", "Firmver se potpisuje Ed25519 ključem", "verifikacija na MCU traje 40 ms umesto 900 ms", ["RSA-2048", "ECDSA P-256"], ["tools/uploader/signing.py"], sup="Firmver se potpisuje RSA-2048 ključem")
mem(14, "decision", "Sesije web prodavnice čuvaju se u bazi (tabela sessions)", "dva servera iza load balancera ne dele disk", ["memcached"], sup="Sesije web prodavnice čuvaju se u fajlovima na disku")
mem(12, "decision", "Licencni ključ je potpisan JWT sa rokom od 12 meseci", "UUID se ne može proveriti offline bez poziva serveru", ["UUID v4 sa proverom na serveru"], ["shop/app/Services/LicenseService.php"], sup="Licencni ključ je UUID v4")
mem(9, "decision", "Cene u korpi prikazuju se sa PDV-om", "zakon o zaštiti potrošača traži krajnju cenu", sup="Cene u korpi prikazuju se bez PDV-a")
mem(6, "decision", "Veličina bloka za upload firmvera je 4096 bajtova preko USB-a, 1024 preko CAN-a", "USB CDC nema ograničenje ISO-TP okvira", sup="Veličina bloka za upload firmvera je 1024 bajta")

# near-duplicate wording, different subsystems
mem(26, "decision", "Timeout za upload je 30 sekundi", "brisanje najvećeg sektora traje do 20 s", paths=["tools/uploader/config.py"])
mem(25, "decision", "Timeout za download je 120 sekundi", "čitanje celog flash-a od 4 MB preko CAN-a je sporo", paths=["tools/uploader/config.py"])
mem(24, "decision", "Timeout sesije u web prodavnici je 30 minuta", "PCI DSS zahteva odjavu neaktivnog kupca")
mem(21, "decision", "Retry za upload: najviše 3 pokušaja sa eksponencijalnim backoff-om", "adapter povremeno vrati NAK kad je magistrala zauzeta", ["fiksna pauza od 1 s"], ["tools/uploader/upload.py"])
mem(20, "decision", "Retry za plaćanje se nikad ne radi automatski", "dvostruka naplata kartice je gora od neuspele porudžbine", ["3 automatska pokušaja"])
mem(19, "decision", "Retry za slanje mejlova: 5 pokušaja kroz red čekanja", "SMTP provajder povremeno vraća 421")
mem(27, "decision", "CRC32 se koristi za proveru celog firmvera", "isti polinom već postoji u bootloaderu", ["SHA-256", "MD5"], ["fw/util/crc32.c"])
mem(27, "decision", "CRC16 se koristi za pojedinačne CAN okvire", "dva bajta staju u okvir od 8 bajtova", paths=["fw/util/crc16.c"])
mem(23, "decision", "Korpa se čuva u localStorage, ne na serveru", "gost ne mora da se registruje da bi kupio", ["korpa u bazi vezana za nalog"], ["web/src/cart/CartStore.ts"])
mem(23, "decision", "Lista želja se čuva na serveru, vezana za nalog", "mora da prati kupca između uređaja", paths=["web/src/cart/WishlistStore.ts"])

# other decisions
mem(33, "decision", "Fakture se numerišu po godini u obliku GGGG-NNNNN", "knjigovođa traži brojeve bez rupa unutar godine", paths=["shop/app/Services/InvoiceService.php"])
mem(17, "decision", "Otkazivanje porudžbine je dozvoljeno samo pre izdavanja fakture", "storno fakture ide ručno preko knjigovodstva", paths=["shop/app/Services/OrderService.php"])
mem(20, "decision", "CAN brzina je 500 kbit/s za sve ECU", "najsporiji podržani ECU ne radi brže")
mem(5, "decision", "U grani other CAN brzina se podiže na 1 Mbit/s", "eksperiment sa novijim ECU", wt="other")
mem(16, "decision", "Logger piše u rotirajući fajl od 5 MB", "korisnici šalju log uz prijavu problema", paths=["core/src/Logger.cpp"])
mem(4, "decision", "U grani other Logger šalje zapise na syslog", "proba za Linux servis", wt="other")
mem(7, "decision", "U grani other OrderService koristi event sourcing", "eksperiment za reviziju izmena", wt="other")
mem(31, "decision", "Serijski port se otvara sa 115200 baud, 8N1", "najveća brzina koju CH340 klonovi stabilno drže", ["921600 baud"], ["tools/uploader/config.py"])
mem(13, "decision", "ApiClient osvežava token 60 sekundi pre isteka", "izbegava 401 usred plaćanja", paths=["web/src/api/http.ts"])
mem(29, "decision", "Limit prijava: 5 neuspešnih pokušaja pa blokada od 15 minuta", "brute-force napadi na naloge kupaca", paths=["shop/app/Http/RateLimiter.php"])
mem(32, "decision", "Cene se čuvaju u EUR centima kao integer", "greške zaokruživanja sa float tipom", ["decimal(10,2)", "float"])

# constraints
mem(36, "constraint", "Ne menjati BOOT_MAGIC 0xB007C0DE jer ga proveravaju stari uređaji na terenu", paths=["fw/boot/bootloader.h"])
mem(15, "constraint", "watchdog_kick se ne sme zvati iz prekidne rutine", "sakrio bi zaglavljenu glavnu petlju", paths=["fw/power/watchdog.c"])
mem(34, "constraint", "Lozinke se nikad ne loguju, ni u debug režimu")
mem(18, "constraint", "Privatni ključ za potpisivanje ne sme u repozitorijum; čita se iz HSM-a", paths=["tools/uploader/keystore.py"])
mem(30, "constraint", "Maksimalna veličina firmvera je 960 KB", "poslednjih 64 KB flash-a rezervisano je za bootloader")

# failure causes
mem(11, "failure_cause", "uds_security_unlock vraća NRC 0x35 jer seed_to_key koristi pogrešan endianness", "ECU šalje seed kao big-endian", paths=["fw/uds/uds_session.c"])
mem(10, "failure_cause", "Upload puca na 87% jer watchdog resetuje MCU tokom brisanja sektora", "brisanje traje duže od perioda watchdog-a; dodat watchdog_kick u petlju brisanja", paths=["fw/flash/flash_drv.c"])
mem(8, "failure_cause", "Webhook za plaćanje odbija zahteve jer se potpis računa nad parsiranim JSON-om", "potpis mora da se računa nad sirovim telom zahteva", paths=["shop/app/Services/PaymentGateway.php"])
mem(6, "failure_cause", "CartStore.total vraća NaN kada je korpa prazna", "reduce je bio bez početne vrednosti", paths=["web/src/cart/CartStore.ts"])
mem(12, "failure_cause", "HexParser odbacuje fajlove sa CRLF završecima linija", "checksum se računao i nad znakom \\r", paths=["core/src/HexParser.cpp"])
mem(3, "failure_cause", "Mejl sa licencom stiže dva puta jer se webhook isporučuje ponovo bez idempotentnog ključa")

# attempts
mem(14, "attempt", "Probali smo DMA za USB CDC prijem — gubi bajtove iznad 2 Mbaud, vraćeno na prekide")
mem(13, "attempt", "Probali smo LZ4 kompresiju firmvera pre upload-a — bootloader nema dovoljno RAM-a za dekompresiju")
mem(11, "attempt", "Probali smo PayPal kao drugi način plaćanja — provizija od 4,5% je previsoka")
mem(9, "attempt", "Probali smo paralelni upload na 4 uređaja preko jednog CAN adaptera — sudari okvira, ostajemo na jednom uređaju")
mem(7, "attempt", "Probali smo bcrypt cost 14 za lozinke — prijava traje 1,2 s, vraćeno na cost 12", paths=["shop/app/Models/User.php"])

E = []
def prompt(days, sid, text):
    E.append({"days_ago": days, "event": "UserPromptSubmit", "payload": {"session_id": sid, "prompt": text}})
def bash(days, sid, tid, cmd, err=None, out=None):
    E.append({"days_ago": days, "event": "PreToolUse", "payload": {"session_id": sid, "tool_name": "Bash", "tool_use_id": tid, "tool_input": {"command": cmd}}})
    if err is not None:
        E.append({"days_ago": days, "event": "PostToolUseFailure", "payload": {"session_id": sid, "tool_name": "Bash", "tool_use_id": tid, "tool_input": {"command": cmd}, "error": err}})
    else:
        E.append({"days_ago": days, "event": "PostToolUse", "payload": {"session_id": sid, "tool_name": "Bash", "tool_use_id": tid, "tool_input": {"command": cmd}, "tool_response": {"stdout": out, "stderr": "", "interrupted": False}}})

prompt(12, "s1", "dodaj proveru poravnanja stranice u flash drajver")
bash(12, "s1", "t1", "make -C fw test", err="Exit code 2\ntest_flash_drv.c:11: flash_write_page: page not aligned")
bash(11, "s1", "t2", "make -C fw test", out="14 Tests 0 Failures 0 Ignored")
prompt(10, "s2", "prebaci potpisivanje na Ed25519")
bash(10, "s2", "t3", "pytest tools/tests/test_signing.py", err="Exit code 1\nValueError: signature length mismatch: expected 64 got 256")
bash(9, "s2", "t4", "pytest tools/tests/test_signing.py", out="2 passed in 0.31s")
prompt(8, "s3", "numeracija faktura mora biti bez rupa")
bash(8, "s3", "t5", "php artisan test --filter OrderServiceTest", err="Exit code 1\nSQLSTATE[23000]: Integrity constraint violation: 1062 Duplicate entry for key orders.invoice_no")
bash(7, "s3", "t6", "php artisan test --filter OrderServiceTest", out="OK (2 tests, 3 assertions)")
bash(6, "s4", "t7", "npm run build", err="Exit code 1\nsrc/util/currency.ts(8,10): error TS2345: Argument of type 'string' is not assignable to parameter of type 'Currency'")
bash(5, "s4", "t8", "npm run build", out="built in 4.2s")
prompt(3, "s5", "dodaj idempotentni ključ u webhook za plaćanje")
bash(2, "s5", "t9", "ctest --output-on-failure", out="100% tests passed, 0 tests failed out of 34")
prompt(1, "s6", "smanji firmver da stane u flash")
bash(1, "s6", "t10", "make -C fw all", err="Exit code 2\nld: region `FLASH' overflowed by 1824 bytes")

Q = []
def q(kind, query, expect=None, **kw):
    d = {"kind": kind, "query": query}
    if expect is not None: d["expect"] = expect
    d.update(kw)
    Q.append(d)

# exact symbols
q("exact_symbol", "retry_upload", "uploader/upload.py")
q("exact_symbol", "retry_download", "uploader/download.py")
q("exact_symbol", "flash_erase_sector", "flash/flash_drv.c")
q("exact_symbol", "seed_to_key", "uds/uds_session.c")
q("exact_symbol", "crc32_update", "util/crc32.c")
q("exact_symbol", "verifyWebhookSignature", "PaymentGateway.php")
q("exact_symbol", "generateLicenseKey", "LicenseService.php")
q("exact_symbol", "convertCurrency", "util/currency.ts")
q("exact_symbol", "HexParser", "HexParser.cpp")
q("exact_symbol", "watchdog_kick", "power/watchdog.c")
q("exact_symbol", "build_manifest", "pack_release.py")
q("exact_symbol", "flash_write_page", "flash/flash_drv.c")
# qualified symbols
q("qualified", "CartStore.addItem", "cart/CartStore.ts")
q("qualified", "WishlistStore.removeItem", "WishlistStore.ts")
q("qualified", "FlashSession::abort", "src/FlashSession.cpp")
q("qualified", "DownloadSession::start", "DownloadSession.cpp")
q("qualified", "transport::open_port", "Transport.cpp")
q("qualified", "InvoiceService.calculateTotal", "InvoiceService.php")
q("qualified", "SrecParser::checksum", "SrecParser.cpp")
q("qualified", "OrderService::cancelOrder", "Services/OrderService.php")
# hex constants
q("hex", "0xB007C0DE", "bootloader.h")
q("hex", "0xEDB88320", "crc32.c")
q("hex", "0xCDEF89AB", "flash_drv.c")
q("hex", "šta je 0x7E8", "can_filter.c")
q("hex", "0x1021", "crc16.c")
# exact strings
q("exact_string", "\"port busy: retry later\"", "SerialPort.cpp")
q("exact_string", "\"invalid record checksum at line\"", "HexParser.cpp")
q("exact_string", "gde je poruka \"Sesija je istekla, prijavite se ponovo\"", "api/auth.ts")
q("exact_string", "\"Webhook signature mismatch\"", "PaymentGateway.php")
q("exact_string", "\"NRC 0x78 response pending\"", "uds_transfer.c")
# why
q("why", "zašto se firmver potpisuje Ed25519 ključem", "40 ms")
q("why", "zasto je korpa u localStorage", "gost ne mora")
q("why", "zašto je timeout za download 120 sekundi", "4 MB")
q("why", "zašto ne radimo automatski retry plaćanja", "dvostruka naplata")
q("why", "why is the license key a JWT", "offline")
q("why", "zašto se cene čuvaju kao integer u centima", "zaokruživanja")
q("why", "zašto 115200 baud", "CH340")
q("why", "zašto upload puca na 87%", "resetuje MCU")
q("why", "razlog za limit od 5 neuspešnih prijava", "brute-force")
q("why", "zašto ApiClient osvežava token ranije", "401")
q("why", "zasto otkazivanje porudzbine nije moguce posle fakture", "storno")
q("why", "why does uds_security_unlock return NRC 0x35", "endianness")
# where
q("where", "gde se računa potpis webhook-a", "PaymentGateway.php")
q("where", "gde je definisan upload_retry_count", "uploader/config.py")
q("where", "gde se briše sektor fleša", "flash/flash_drv.c")
q("where", "gde se proverava lozinka korisnika", "Models/User.php")
q("where", "where is the intel hex line parsed", "HexParser.cpp")
q("where", "gde šaljemo mejl sa licencom", "Mailer.php")
q("where", "gde se osvežava token", "api/http.ts")
q("where", "gde je izračunavanje ukupne cene porudžbine", "Services/OrderService.php")
q("where", "u kom fajlu je formatiranje cene", "currency.ts")
q("where", "where do we kick the watchdog during sector erase", "flash/flash_drv.c")
q("where", "gde se pakuje izdanje", "pack_release.py")
q("where", "gde su testovi za retry_upload", "tests/test_upload.py")
# tried
q("tried", "šta smo probali za USB prijem", "DMA")
q("tried", "sta smo probali sa kompresijom firmvera", "LZ4")
q("tried", "what did we try for parallel upload", "sudari okvira")
q("tried", "da li smo pokušali drugi način plaćanja", "PayPal")
q("tried", "šta smo probali za heširanje lozinki", "bcrypt")
q("tried", "koji pokusaji su propali kod USB CDC-a", "DMA")
# stale / superseded
q("stale", "koja je veličina bloka za upload firmvera", "4096 bajtova", stale=["256 bajtova", "1024 bajta"])
q("stale", "u kom formatu je licencni ključ", "JWT", stale=["Licencni ključ je UUID v4"])
q("stale", "kako se čuvaju sesije web prodavnice", "tabela sessions", stale=["fajlovima na disku"])
q("stale", "kojim algoritmom se potpisuje firmver", "Ed25519 ključem", stale=["RSA-2048 ključem"])
q("stale", "da li se cene u korpi prikazuju sa PDV-om", "sa PDV-om", stale=["bez PDV-a"])
q("stale", "upload block size over USB", "4096 bajtova", stale=["256 bajtova", "1024 bajta"])
# as-of
q("as_of", "veličina bloka za upload", "256 bajtova", as_of_days_ago=30)
q("as_of", "veličina bloka za upload", "1024 bajta", as_of_days_ago=15)
q("as_of", "format licencnog ključa", "Licencni ključ je UUID v4", as_of_days_ago=20)
q("as_of", "čime se potpisuje firmver", "RSA-2048 ključem", as_of_days_ago=25)
q("as_of", "sesije prodavnice", "fajlovima na disku", as_of_days_ago=20)
# events / tool failures
q("event", "page not aligned", "FAIL: make -C fw test")
q("event", "koja komanda je pala sa signature length mismatch", "FAIL: pytest")
q("event", "Integrity constraint violation orders.invoice_no", "FAIL: php artisan test")
q("event", "TS2345 Currency", "FAIL: npm run build")
q("event", "FLASH overflowed", "FAIL: make -C fw all")
q("event", "šta je korisnik tražio za webhook", "idempotentni ključ u webhook")
# wrong-worktree traps
q("worktree", "gde je OrderService", "Services/OrderService.php", trap="Legacy/OrderService.php")
q("worktree", "koja je CAN brzina", "500 kbit/s", trap="1 Mbit/s")
q("worktree", "u šta Logger piše zapise", "rotirajući fajl", trap="syslog")
q("worktree", "gde je retry_upload", "uploader/upload.py", trap="upload_exp.py")
# paraphrases reachable only through the Serbian→English lexicon
q("paraphrase", "gde je ograničenje broja neuspelih prijava", "RateLimiter.php")
q("paraphrase", "gde se otkazuje porudžbina", "Services/OrderService.php")
q("paraphrase", "gde se poništava licenca", "LicenseService.php")
q("paraphrase", "gde učitavamo privatni ključ", "keystore.py")
q("paraphrase", "gde se racuna kontrolna suma hex zapisa", "HexParser.cpp")
q("paraphrase", "gde je kružni bafer", "ringbuf.c")
q("paraphrase", "gde se osvežava sesija korisnika", "api/auth.ts")
q("paraphrase", "gde dodajemo stavku u listu želja", "WishlistStore.ts")
q("paraphrase", "gde je povraćaj novca kupcu", "PaymentGateway.php")
# constraints
q("constraint", "smem li da promenim BOOT_MAGIC", "stari uređaji")
q("constraint", "sme li watchdog_kick iz prekida", "prekidne rutine")
q("constraint", "can we log passwords in debug mode", "nikad ne loguju")
q("constraint", "kolika je maksimalna veličina firmvera", "960 KB")
# negatives: nothing relevant exists
q("negative", "gde je implementiran Bluetooth pairing", expect_none=True)
q("negative", "zašto koristimo Redis za keš sesija", expect_none=True)
q("negative", "šta smo probali sa GraphQL API-jem", expect_none=True)
q("negative", "gde je Kubernetes deployment konfiguracija", expect_none=True)
q("negative", "MongoDB migration decision", expect_none=True)
q("negative", "0xDEADBEEF", expect_none=True)
q("negative", "\"kernel panic not syncing\"", expect_none=True)
q("negative", "gde se šalje SMS obaveštenje kupcu", expect_none=True)
q("negative", "parse_elf_header", expect_none=True)
q("negative", "zašto je odabran PostgreSQL umesto MySQL", expect_none=True)
# negatives without any capitalised name (harder: no "unknown proper noun" signal)
q("negative", "gde je bluetooth uparivanje", expect_none=True)
q("negative", "zasto koristimo redis za kes", expect_none=True)

# held-out: written AFTER the lexicon and ranking were frozen; never used for tuning
q("heldout", "gde se proverava potpis firmvera", "uploader/signing.py")
q("heldout", "gde se zaključava nalog posle previše pokušaja", "RateLimiter.php")
q("heldout", "gde se generiše broj fakture", "InvoiceService.php")
q("heldout", "gde se uklanja stavka iz korpe", "cart/CartStore.ts")
q("heldout", "gde se šalje potvrda porudžbine", "Mailer.php")
q("heldout", "zašto fakture nemaju rupe u brojevima", "knjigovođa")
q("heldout", "where is the bootloader magic checked", "boot/bootloader.c")
q("heldout", "gde se podešava brzina CAN magistrale", "can_filter.c")
q("heldout", "kako se zove funkcija za skok u aplikaciju", "boot/bootloader.c")
q("heldout", "why is the watchdog not kicked from interrupts", "zaglavljenu")
q("heldout", "šta se desilo sa webhook potpisom", "parsiranim JSON")
q("heldout", "gde čitamo stranicu iz fleša", "flash/flash_drv.c")
q("heldout", "which command failed in the frontend build", "FAIL: npm run build")
q("heldout", "kada ističe licenca", "12 meseci")
q("heldout_negative", "gde je implementiran OAuth login preko Google naloga", expect_none=True)
q("heldout_negative", "zašto smo prešli na Rust za firmver", expect_none=True)

post = [{"path": "tools/uploader/upload.py", "content": F["tools/uploader/upload.py"].replace("0.2 * (2 ** attempt)", "0.5")}]

files = [{"path": p, "content": c} for p, c in F.items()] + [{"path": p, "content": c, "worktree": "other"} for p, c in OTHER.items()]
ds = {
    "version": 2,
    "files": files,
    "memories": M,
    "events": E,
    "questions": Q,
    "handoff_expect": {"open": ["make -C fw all", "FAILED"], "changed": ["implementation now differs: tools/uploader/upload.py"]},
    "post_changes": post,
}
json.dump(ds, open(sys.argv[1], "w"), ensure_ascii=False, indent=1)
kinds = {}
for x in Q: kinds[x["kind"]] = kinds.get(x["kind"], 0) + 1
print(len(files), "files;", len(M), "memories;", len(E), "events;", len(Q), "questions;", kinds)
