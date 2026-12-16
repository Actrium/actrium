#import <React/RCTBridgeModule.h>

@interface RCT_EXTERN_MODULE(GuestFileExport, NSObject)

RCT_EXTERN_METHOD(save:(NSString *)tabId
                  reloadKey:(NSNumber *)reloadKey
                  request:(NSString *)request
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

RCT_EXTERN_METHOD(saveInWindow:(NSString *)tabId
                  reloadKey:(NSNumber *)reloadKey
                  windowId:(NSString *)windowId
                  request:(NSString *)request
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

@end
