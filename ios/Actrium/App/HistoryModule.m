#import <React/RCTBridgeModule.h>

@interface RCT_EXTERN_MODULE(HistoryModule, NSObject)

RCT_EXTERN_METHOD(openHistoryItem:(NSString *)tabId :(NSString *)itemId)
RCT_EXTERN_METHOD(openHistoryItemInWindow:(NSString *)tabId windowId:(NSString *)windowId itemId:(NSString *)itemId)
RCT_EXTERN_METHOD(deleteHistoryItem:(NSString *)tabId :(NSString *)itemId)
RCT_EXTERN_METHOD(setHistoryPage:(NSString *)tabId :(NSNumber *)page)
RCT_EXTERN_METHOD(restoreGroup:(NSString *)groupId)
RCT_EXTERN_METHOD(clearHistory)

@end
