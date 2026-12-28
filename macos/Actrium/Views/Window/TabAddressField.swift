import SwiftUI

struct TabAddressField: View {
    let addressText: String
    let actions: TabAddressActions?
    let edit: () -> Void

    @State private var isHovered = false

    var body: some View {
        HStack(spacing: 0) {
            Text(addressText.isEmpty ? "Search or enter website name" : addressText)
                .font(.system(size: 12.5))
                .foregroundStyle(textColor)
                .lineLimit(1)
                .truncationMode(addressText.isEmpty ? .tail : .middle)
                .frame(minWidth: 44, maxWidth: .infinity, minHeight: 24, alignment: .leading)
                .contentShape(Rectangle())
                .onHover { isHovered = $0 }
                .onTapGesture(perform: edit)
            // Offer actions all space beyond the editable minimum before truncating the text.
            actions?.layoutPriority(1)
        }
    }

    private var textColor: Color {
        if addressText.isEmpty {
            return isHovered ? AppColors.tabSecondaryInteractiveHoverColor : .secondary
        }
        return isHovered ? AppColors.tabPrimaryInteractiveHoverColor : .primary
    }
}

struct TabAddressActions: View {
    let isBookmarked: Bool
    let canBookmark: Bool
    let reload: () -> Void
    let bookmark: () -> Void
    let share: (() -> Void)?
    let close: () -> Void

    private var bookmarkTitle: String { isBookmarked ? "Remove from Favorites" : "Add to Favorites" }

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 0) {
                HoverIconButton(symbol: "arrow.clockwise", help: "Reload", action: reload)
                HoverIconButton(
                    symbol: isBookmarked ? "star.fill" : "star",
                    help: bookmarkTitle, disabled: !canBookmark, action: bookmark
                )
                if let share {
                    HoverIconButton(symbol: "square.and.arrow.up", help: "Share", action: share)
                }
                HoverIconButton(symbol: "xmark", help: "Close Tab", action: close)
            }
            .fixedSize()

            Menu {
                Button("Reload", action: reload)
                Button(bookmarkTitle, action: bookmark).disabled(!canBookmark)
                if let share { Button("Share", action: share) }
                Divider()
                Button("Close Tab", action: close)
            } label: {
                Image(systemName: "ellipsis")
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .frame(width: 24, height: 24)
            .accessibilityLabel("More Tab Actions")
            .help("More Tab Actions")
        }
    }
}
