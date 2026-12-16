#import <AppKit/AppKit.h>

// NSH applies setColorScheme to NSApp. Observe the resolved appearance so
// system changes and the app's explicit override use the same path.
@interface SoftphoneDockIcon : NSObject
@end

@implementation SoftphoneDockIcon
+ (void)load {
    @autoreleasepool {
        [[NSNotificationCenter defaultCenter] addObserver:self
            selector:@selector(start:) name:NSApplicationDidFinishLaunchingNotification object:nil];
    }
}

+ (void)start:(NSNotification *)notification {
    static SoftphoneDockIcon *observer;
    observer = [self new];
    [NSApp addObserver:observer forKeyPath:@"effectiveAppearance"
               options:NSKeyValueObservingOptionInitial | NSKeyValueObservingOptionNew context:NULL];
}

- (void)observeValueForKeyPath:(NSString *)keyPath ofObject:(id)object
                       change:(NSDictionary *)change context:(void *)context {
    dispatch_async(dispatch_get_main_queue(), ^{
        NSAppearanceName mode = [NSApp.effectiveAppearance bestMatchFromAppearancesWithNames:
            @[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]];
        NSString *name = [mode isEqualToString:NSAppearanceNameDarkAqua] ? @"Softphone" : @"SoftphoneLight";
        NSURL *url = [NSBundle.mainBundle URLForResource:name withExtension:@"icns"];
        NSImage *image = url ? [[NSImage alloc] initWithContentsOfURL:url] : nil;
        if (image) NSApp.applicationIconImage = image;
    });
}
@end
