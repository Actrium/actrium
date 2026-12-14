#import <React/RCTBridgeModule.h>

@interface RCT_EXTERN_MODULE(BookmarksModule, NSObject)

RCT_EXTERN_METHOD(openBookmark:(NSString *)tabId :(NSString *)bookmarkId)
RCT_EXTERN_METHOD(deleteBookmark:(NSString *)tabId :(NSString *)bookmarkId)

@end
