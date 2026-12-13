import XCTest
@testable import Alfred

/// Short pairing code input, hub address parsing and the docs/mobile-api.md › Short code vectors
/// (same values as the hub's `mobile/tests.rs::short_code_published_vectors`).
final class ShortCodeTests: XCTestCase {
    func testPasteFormsNormalise() {
        for typed in ["K7QM2XRP", "k7qm-2xrp", " K7QM 2XRP\n", "K7QM–2XRP", "k7-qm-2x-rp", "K7QM‑2XRP"] {
            XCTAssertEqual(ShortCode.normalize(typed), "K7QM2XRP", typed)
        }
    }

    func testExcludedCharactersAreRejected() {
        for bad in ["K7QM2XR0", "K7QM2XR1", "K7QM2XRI", "K7QM2XRL", "K7QM2XRO", "K7QM2XRU", "K7QM2XRé", "K7QM2XR!"] {
            XCTAssertNil(ShortCode.normalize(bad), bad)
            XCTAssertTrue(ShortCode.filter(bad).rejected, bad)
            XCTAssertEqual(ShortCode.filter(bad).code, "K7QM2XR", bad)
        }
        // Lower-case excluded letters too (i, l, o, u are not mapped to anything).
        XCTAssertEqual(ShortCode.filter("abo").code, "AB")
        XCTAssertTrue(ShortCode.filter("abo").rejected)
        // Separators are not "rejected".
        XCTAssertFalse(ShortCode.filter("K7QM - 2X").rejected)
        XCTAssertNil(ShortCode.normalize("K7QM2XR"))
        XCTAssertNil(ShortCode.normalize("K7QM2XRPP"))
        XCTAssertEqual(ShortCode.alphabet.count, 30)
    }

    func testDisplayAndGrouping() {
        XCTAssertEqual(ShortCode.display("K7QM2XRP"), "K7QM-2XRP")
        XCTAssertEqual(ShortCode.grouped("179186"), "179 186")
    }

    func testPublishedVectors() {
        let hubPub = Base64URL.decode("e06Qm75__kTEZaIgA31gjuNYl9Me-XLwf3SJLLD3PxM")!
        XCTAssertEqual(ShortCode.lookupID("K7QM2XRP"), "50e6766da9f353635298aa54b07efeca3158cd2c2322f4372ea046c6b8b56ddc")
        XCTAssertEqual(ShortCode.checkCode(hubPub: hubPub, code: "K7QM2XRP"), "179186")
    }

    func testCheckCodeKeepsLeadingZeros() {
        // Some code / key gives a check value below 100000: still 6 digits.
        let key = Data(repeating: 7, count: 32)
        for c in ["22222222", "AAAAAAAA", "ZZZZZZZZ", "23456789", "K7QM2XRP"] {
            XCTAssertEqual(ShortCode.checkCode(hubPub: key, code: c).count, 6)
        }
    }

    func testAddressParsing() {
        let cases: [(String, String?)] = [
            ("alfred.local:8123", "http://alfred.local:8123"),
            ("alfred.local", "http://alfred.local:8123"),
            ("  192.168.1.20 ", "http://192.168.1.20:8123"),
            ("192.168.1.20:80", "http://192.168.1.20:80"),
            ("http://192.168.1.20", "http://192.168.1.20"),
            ("HTTP://Alfred.local:8123/", "http://Alfred.local:8123"),
            ("https://home.example.com", "https://home.example.com"),
            ("https://home.example.com/some/path?x=1", "https://home.example.com"),
            ("[fe80::1]:8123", "http://[fe80::1]:8123"),
            ("fe80::1", "http://[fe80::1]:8123"),
            ("", nil),
            ("alfred local", nil),
            ("ftp://alfred.local", nil),
            ("alfred.local:99999", nil),
            ("http://", nil),
        ]
        for (input, want) in cases {
            XCTAssertEqual(HubAddress.parse(input)?.absoluteString, want, input)
        }
        XCTAssertEqual(HubAddress.label(URL(string: "http://alfred.local:8123")!), "alfred.local:8123")
        XCTAssertEqual(HubAddress.parse("alfred.local:8123")!.appending(path: "api/mobile/pair/lookup").absoluteString, "http://alfred.local:8123/api/mobile/pair/lookup")
    }
}
