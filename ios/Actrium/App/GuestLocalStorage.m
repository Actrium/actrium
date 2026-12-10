#import <React/RCTBridgeModule.h>

@interface RCT_EXTERN_MODULE(GuestLocalStorage, NSObject)

RCT_EXTERN_METHOD(perform:(NSString *)tabId
                  documentId:(NSString *)documentId
                  operation:(NSString *)operation
                  inputJSON:(NSString *)inputJSON
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

@end
