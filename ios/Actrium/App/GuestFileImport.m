#import <React/RCTBridgeModule.h>

@interface RCT_EXTERN_MODULE(GuestFileImport, NSObject)

RCT_EXTERN_METHOD(pick:(NSString *)tabId
                  reloadKey:(NSNumber *)reloadKey
                  source:(NSString *)source
                  accept:(NSArray *)accept
                  multiple:(BOOL)multiple
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

RCT_EXTERN_METHOD(pickCached:(NSString *)tabId
                  reloadKey:(NSNumber *)reloadKey
                  source:(NSString *)source
                  accept:(NSArray *)accept
                  multiple:(BOOL)multiple
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

RCT_EXTERN_METHOD(pickInWindow:(NSString *)tabId
                  reloadKey:(NSNumber *)reloadKey
                  windowId:(NSString *)windowId
                  source:(NSString *)source
                  accept:(NSArray *)accept
                  multiple:(BOOL)multiple
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

RCT_EXTERN_METHOD(pickCachedInWindow:(NSString *)tabId
                  reloadKey:(NSNumber *)reloadKey
                  windowId:(NSString *)windowId
                  source:(NSString *)source
                  accept:(NSArray *)accept
                  multiple:(BOOL)multiple
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

RCT_EXTERN_METHOD(pickReferenced:(NSString *)tabId
                  reloadKey:(NSNumber *)reloadKey
                  source:(NSString *)source
                  accept:(NSArray *)accept
                  multiple:(BOOL)multiple
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

RCT_EXTERN_METHOD(pickReferencedInWindow:(NSString *)tabId
                  reloadKey:(NSNumber *)reloadKey
                  windowId:(NSString *)windowId
                  source:(NSString *)source
                  accept:(NSArray *)accept
                  multiple:(BOOL)multiple
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

RCT_EXTERN_METHOD(setPreviewLayout:(NSString *)tabId
                  reloadKey:(nonnull NSNumber *)reloadKey
                  fileId:(NSString *)fileId
                  placement:(NSDictionary *)placement
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

RCT_EXTERN_METHOD(setPreviewLayoutInWindow:(NSString *)tabId
                  reloadKey:(nonnull NSNumber *)reloadKey
                  windowId:(NSString *)windowId
                  fileId:(NSString *)fileId
                  placement:(NSDictionary *)placement
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

RCT_EXTERN_METHOD(accessFile:(NSString *)tabId
                  reloadKey:(NSNumber *)reloadKey
                  operation:(NSString *)operation
                  fileId:(NSString *)fileId
                  offset:(NSNumber *)offset
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

RCT_EXTERN_METHOD(accessFileInWindow:(NSString *)tabId
                  reloadKey:(NSNumber *)reloadKey
                  windowId:(NSString *)windowId
                  operation:(NSString *)operation
                  fileId:(NSString *)fileId
                  offset:(NSNumber *)offset
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

RCT_EXTERN_METHOD(cachedAttachment:(NSString *)tabId
                  reloadKey:(NSNumber *)reloadKey
                  action:(NSString *)action
                  fileId:(NSString *)fileId
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

RCT_EXTERN_METHOD(cachedAttachmentInWindow:(NSString *)tabId
                  reloadKey:(NSNumber *)reloadKey
                  windowId:(NSString *)windowId
                  action:(NSString *)action
                  fileId:(NSString *)fileId
                  resolver:(RCTPromiseResolveBlock)resolve
                  rejecter:(RCTPromiseRejectBlock)reject)

@end
