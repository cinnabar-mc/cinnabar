// The iOS client declares one application scene. Keep its live Bedrock transport
// running during a brief interruption, within UIKit's shared background budget.
#import <UIKit/UIKit.h>
#include <stdbool.h>

// Only the main queue accesses these, including UIKit's expiration handler.
static NSUInteger sessions;
static UIBackgroundTaskIdentifier task;
static BOOL attempted;

static void endSessionTask(void) {
    if (task == UIBackgroundTaskInvalid) return;
    UIBackgroundTaskIdentifier ended = task;
    task = UIBackgroundTaskInvalid;
    [UIApplication.sharedApplication endBackgroundTask:ended];
}

static void beginSessionTask(void) {
    if (!sessions || attempted) return;
    attempted = YES;
    __block UIBackgroundTaskIdentifier issued = UIBackgroundTaskInvalid;
    issued = [UIApplication.sharedApplication beginBackgroundTaskWithName:@"Bedrock server connection"
        expirationHandler:^{
            if (task == issued) endSessionTask();
        }];
    task = issued;
}

static BOOL isGameScene(NSNotification *note) {
    UIScene *scene = note.object;
    return [scene.session.role isEqualToString:UIWindowSceneSessionRoleApplication];
}

static void observeGameScene(void) {
    task = UIBackgroundTaskInvalid;
    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    void (^leaving)(NSNotification *) = ^(NSNotification *note) {
        if (isGameScene(note)) beginSessionTask();
    };
    [center addObserverForName:UISceneWillDeactivateNotification object:nil queue:nil usingBlock:leaving];
    // A first connection can open between deactivation and entry into the background.
    [center addObserverForName:UISceneDidEnterBackgroundNotification object:nil queue:nil usingBlock:leaving];
    [center addObserverForName:UISceneDidActivateNotification object:nil queue:nil
        usingBlock:^(NSNotification *note) {
            if (isGameScene(note)) {
                endSessionTask();
                attempted = NO;
            }
        }];
    [center addObserverForName:UISceneDidDisconnectNotification object:nil queue:nil
        usingBlock:^(NSNotification *note) {
            if (isGameScene(note)) endSessionTask();
        }];
}

// The Go core may call from any thread. Transfers can briefly overlap sessions.
void CinnabarSessionActivity(bool opened) {
    dispatch_async(dispatch_get_main_queue(), ^{
        static dispatch_once_t once;
        dispatch_once(&once, ^{ observeGameScene(); });
        if (opened) {
            sessions++;
            // A join may finish while the scene is already leaving the foreground.
            if (UIApplication.sharedApplication.applicationState != UIApplicationStateActive) {
                beginSessionTask();
            }
        } else if (sessions != 0 && --sessions == 0) {
            endSessionTask();
        }
    });
}
