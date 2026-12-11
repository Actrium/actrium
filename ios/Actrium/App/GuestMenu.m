#import <React/RCTBridgeModule.h>

@interface RCT_EXTERN_MODULE(GuestMenu, NSObject)

RCT_EXTERN_METHOD(show:(NSString *)tabId
                  reloadKey:(NSNumber *)reloadKey
                  contentJSON:(NSString *)contentJSON
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

RCT_EXTERN_METHOD(showInWindow:(NSString *)tabId
                  reloadKey:(NSNumber *)reloadKey
                  contentJSON:(NSString *)contentJSON
                  windowId:(NSString *)windowId
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

@end
