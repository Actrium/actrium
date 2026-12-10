#import <React/RCTBridgeModule.h>

@interface RCT_EXTERN_MODULE(GuestFileExport, NSObject)

RCT_EXTERN_METHOD(save:(NSString *)tabId
                  reloadKey:(NSNumber *)reloadKey
                  name:(NSString *)name
                  base64:(NSString *)base64
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

@end
