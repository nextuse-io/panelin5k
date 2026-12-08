// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// The parts of CoreGraphics' private virtual display classes that VirtualDisplay.swift uses. Names and types come
// from the Objective-C runtime (class_copyPropertyList / class_copyMethodList on macOS 27.2, 2026-12-01);
// VirtualDisplayRuntimeTests checks them against the running system.
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

@class CGVirtualDisplayDescriptor, CGVirtualDisplaySettings;

/// The display; it exists as long as this object does.
@interface CGVirtualDisplay : NSObject
@property (readonly) uint32_t displayID;
- (nullable instancetype)initWithDescriptor:(CGVirtualDisplayDescriptor *)d;
- (BOOL)applySettings:(CGVirtualDisplaySettings *)s;
@end

/// Width, height (I) and refresh rate (d).
@interface CGVirtualDisplayMode : NSObject
- (instancetype)initWithWidth:(uint32_t)w height:(uint32_t)h refreshRate:(double)hz;
@end

/// What can change after creation.
@interface CGVirtualDisplaySettings : NSObject
@property (strong) NSArray<CGVirtualDisplayMode *> *modes;
@property uint32_t hiDPI;
@end

/// What identifies the display: EDID-like data.
@interface CGVirtualDisplayDescriptor : NSObject
// identity
@property (strong) NSString *name;
@property uint32_t vendorID, productID, serialNum;
// size
@property CGSize sizeInMillimeters;
@property uint32_t maxPixelsWide, maxPixelsHigh;
// chromaticities (CIE xy)
@property CGPoint redPrimary, greenPrimary, bluePrimary, whitePoint;
// callbacks; the block's arguments are not known to the runtime and are not used
@property (strong) dispatch_queue_t queue;
@property (copy, nullable) void (^terminationHandler)(void);
@end

NS_ASSUME_NONNULL_END
