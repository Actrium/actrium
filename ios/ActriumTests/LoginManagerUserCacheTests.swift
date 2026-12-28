import XCTest
@testable import Actrium

final class LoginManagerUserCacheTests: XCTestCase {
    private var suiteName: String!
    private var defaults: UserDefaults!

    override func setUp() {
        super.setUp()
        suiteName = "LoginManagerUserCacheTests.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)
        defaults.removePersistentDomain(forName: suiteName)
    }

    override func tearDown() {
        defaults.removePersistentDomain(forName: suiteName)
        defaults = nil
        suiteName = nil
        super.tearDown()
    }

    func testRestoresPreviouslyCachedWeChatUserPayload() {
        let legacyWeChatJSON = """
        {
          "user": {
            "dn": "cn=user-wechat-1,ou=people,dc=example,dc=com",
            "cn": "user-wechat-1",
            "display_name": "WeChat Tester",
            "mail": "wechat@example.com"
          },
          "profiles": [
            {
              "dn": "cn=prof-1,ou=profiles,dc=example,dc=com",
              "cn": "prof-1",
              "id": "wx-open-id-1",
              "domain": "weixin.qq.com",
              "display_name": "WeChat Tester"
            }
          ]
        }
        """
        let betaKey = "Actrium.globalUserInfo" + AuthCoreBridge.storageSuffix(for: AuthEnvironmentContract.beta)
        defaults.set(legacyWeChatJSON, forKey: betaKey)

        let manager = LoginManager(userDefaults: defaults, observeNotifications: false)

        XCTAssertTrue(manager.isLoggedIn)
        XCTAssertEqual(manager.currentUser?.user.cn, "user-wechat-1")
        XCTAssertEqual(manager.currentUser?.profiles.first?.identityType, .wechat)
        XCTAssertEqual(manager.loginType, .wechat)
    }

    func testSaveAndRestoreAppleUserRoundTrip() {
        let savedUser = UserDetailData(
            user: CachedUserInfo(
                dn: "cn=user-apple-2,ou=people,dc=example,dc=com",
                cn: "user-apple-2",
                displayName: "Apple Tester",
                mail: "apple@example.com"
            ),
            profiles: [
                CachedUserProfile(
                    dn: "cn=prof-2,ou=profiles,dc=example,dc=com",
                    cn: "prof-2",
                    id: "apple-sub-2",
                    domain: "apple.com",
                    displayName: "Apple Tester"
                )
            ]
        )

        let writer = LoginManager(userDefaults: defaults, observeNotifications: false)
        writer.saveGlobalUserInfo(savedUser)

        let reader = LoginManager(userDefaults: defaults, observeNotifications: false)

        XCTAssertTrue(reader.isLoggedIn)
        XCTAssertEqual(reader.currentUser, savedUser)
        XCTAssertEqual(reader.currentUser?.user.cn, "user-apple-2")
        XCTAssertEqual(reader.currentUser?.profiles.first?.identityType, .apple)
        XCTAssertEqual(reader.loginType, .apple)
    }
}
