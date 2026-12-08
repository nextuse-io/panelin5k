// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
import CGVirtualDisplayPrivate
import XCTest

/// The private classes still look the way CGVirtualDisplayPrivate.h declares them. Creates no display.
final class VirtualDisplayRuntimeTests: XCTestCase {
    private func encoding(_ cls: String, _ sel: String) throws -> String {
        let c: AnyClass = try XCTUnwrap(NSClassFromString(cls), cls)
        let m = try XCTUnwrap(class_getInstanceMethod(c, NSSelectorFromString(sel)), "\(cls) \(sel)")
        return String(cString: try XCTUnwrap(method_getTypeEncoding(m)))
    }

    func testMethods() throws {
        for (cls, sel, types) in [
            ("CGVirtualDisplay", "displayID", "I16@0:8"),
            ("CGVirtualDisplay", "initWithDescriptor:", "@24@0:8@16"),
            ("CGVirtualDisplay", "applySettings:", "B24@0:8@16"),
            ("CGVirtualDisplayMode", "initWithWidth:height:refreshRate:", "@32@0:8I16I20d24"),
            ("CGVirtualDisplaySettings", "setModes:", "v24@0:8@16"),
            ("CGVirtualDisplaySettings", "setHiDPI:", "v20@0:8I16"),
            ("CGVirtualDisplayDescriptor", "setName:", "v24@0:8@16"),
            ("CGVirtualDisplayDescriptor", "setVendorID:", "v20@0:8I16"),
            ("CGVirtualDisplayDescriptor", "setProductID:", "v20@0:8I16"),
            ("CGVirtualDisplayDescriptor", "setSerialNum:", "v20@0:8I16"),
            ("CGVirtualDisplayDescriptor", "setSizeInMillimeters:", "v32@0:8{CGSize=dd}16"),
            ("CGVirtualDisplayDescriptor", "setMaxPixelsWide:", "v20@0:8I16"),
            ("CGVirtualDisplayDescriptor", "setMaxPixelsHigh:", "v20@0:8I16"),
            ("CGVirtualDisplayDescriptor", "setRedPrimary:", "v32@0:8{CGPoint=dd}16"),
            ("CGVirtualDisplayDescriptor", "setGreenPrimary:", "v32@0:8{CGPoint=dd}16"),
            ("CGVirtualDisplayDescriptor", "setBluePrimary:", "v32@0:8{CGPoint=dd}16"),
            ("CGVirtualDisplayDescriptor", "setWhitePoint:", "v32@0:8{CGPoint=dd}16"),
            ("CGVirtualDisplayDescriptor", "setQueue:", "v24@0:8@16"),
            ("CGVirtualDisplayDescriptor", "setTerminationHandler:", "v24@0:8@?16"),
        ] { XCTAssertEqual(try encoding(cls, sel), types, "\(cls) \(sel)") }
    }

    func testValuesReadBack() {
        let d = CGVirtualDisplayDescriptor()
        d.name = "Test"; d.serialNum = 42; d.maxPixelsWide = 6400
        d.redPrimary = CGPoint(x: 0.68, y: 0.32)
        d.queue = .main
        d.terminationHandler = {}
        XCTAssertEqual(d.name, "Test"); XCTAssertEqual(d.serialNum, 42); XCTAssertEqual(d.maxPixelsWide, 6400)
        XCTAssertEqual(d.redPrimary.x, 0.68, accuracy: 0.001)
        XCTAssertNotNil(d.terminationHandler)
        let s = CGVirtualDisplaySettings()
        s.hiDPI = 1
        s.modes = [CGVirtualDisplayMode(width: 2560, height: 1440, refreshRate: 60)]
        XCTAssertEqual(s.hiDPI, 1); XCTAssertEqual(s.modes.count, 1)
        XCTAssertEqual(s.modes[0].value(forKey: "width") as? UInt32, 2560)
        XCTAssertEqual(s.modes[0].value(forKey: "refreshRate") as? Double, 60)
    }
}
