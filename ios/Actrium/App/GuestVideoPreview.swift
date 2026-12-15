import AVKit
import Combine
import UIKit

@MainActor
final class GuestVideoPreview {
    let session: Int
    private let controller = AVPlayerViewController()
    private var observations = Set<AnyCancellable>()

    init(session: Int) { self.session = session }

    func attach(player: AVPlayer, root: UIView, parent: UIViewController, top: CGFloat,
                model: BrowserViewModel, tab: UUID) {
        controller.allowsPictureInPicturePlayback = false
        controller.player = player
        parent.addChild(controller)
        let view = controller.view!
        view.backgroundColor = .black
        view.translatesAutoresizingMaskIntoConstraints = false
        root.addSubview(view)
        NSLayoutConstraint.activate([
            view.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            view.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            view.topAnchor.constraint(equalTo: root.topAnchor, constant: top),
            view.bottomAnchor.constraint(equalTo: root.bottomAnchor),
        ])
        controller.didMove(toParent: parent)
        model.$currentTabId.sink { [weak self] current in
            self?.controller.view.isHidden = current != tab
            if current != tab { self?.controller.player?.pause() }
        }.store(in: &observations)
        NotificationCenter.default.publisher(for: UIApplication.willResignActiveNotification)
            .sink { [weak player] _ in player?.pause() }
            .store(in: &observations)
    }

    func closing(session: Int) -> GuestVideoPreview? {
        guard self.session == session else { return self }
        finish()
        return nil
    }

    func finish() {
        observations.removeAll()
        controller.player?.pause()
        controller.player?.replaceCurrentItem(with: nil)
        controller.player = nil
        guard controller.parent != nil else { return }
        controller.willMove(toParent: nil)
        controller.view.removeFromSuperview()
        controller.removeFromParent()
    }
}
