import SwiftUI
import XeniaCore

/// Share Contact in an XMPP account's page: a row on iPhone that opens the code, a button on
/// the Mac that shows it in a sheet.
struct ShareContactRow: View {
    let account: AccountInfo

    #if os(macOS)
    @State private var isShowing = false
    #endif

    var body: some View {
        #if os(iOS)
        NavigationLink {
            ScrollView {
                ContactCodeView(account: account)
                    .padding(.vertical, Theme.Spacing.xxl)
                    .frame(maxWidth: .infinity)
            }
            .background(Color.groupedBackground)
            .navigationTitle(OnboardingCopy.shareContact)
            .inlineTitle()
        } label: {
            Label {
                Text(OnboardingCopy.shareContact)
            } icon: {
                SettingsIconTile(systemImage: "qrcode", color: .blue)
            }
        }
        #else
        SettingsDetailRow(title: Text(OnboardingCopy.shareContact), detail: Text(account.address ?? ""), systemImage: "qrcode", tint: .blue) {
            Button(OnboardingCopy.showCode) { isShowing = true }
        }
        .sheet(isPresented: $isShowing) {
            MacSheet(width: 380) {
                MacSheetHeader(OnboardingCopy.shareContact)
                ContactCodeView(account: account)
                    .frame(maxWidth: .infinity)
                    .padding(.horizontal, MacSheetMetrics.margin)
                    .padding(.top, Theme.Spacing.s)
            } actions: {
                Button(OrganizeCopy.done) { isShowing = false }
                    .sheetPrimaryAction()
            }
            .onExitCommand { isShowing = false }
        }
        #endif
    }
}

/// An account's contact code: a QR code of its contact link, who it is, and the link to share
/// or copy. Scanned by someone else's XMPP app, it adds this account as their contact.
struct ContactCodeView: View {
    let account: AccountInfo

    @Environment(AppModel.self) private var model
    @State private var link: String?
    @State private var code: CGImage?
    @State private var failed = false

    var body: some View {
        VStack(spacing: Theme.Spacing.xl) {
            codeTile
            VStack(spacing: Theme.Spacing.xxs) {
                Text(account.displayName ?? account.displayTitle)
                    .font(.title3.bold())
                    .multilineTextAlignment(.center)
                if let address = account.address {
                    Text(address)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                }
            }
            HStack(spacing: Theme.Spacing.m) {
                if let link {
                    shareButton(link)
                    CopyButton(text: link)
                } else {
                    // The same buttons while the link loads, so nothing moves when it arrives.
                    Button {} label: { Label(OnboardingCopy.share, systemImage: "square.and.arrow.up") }
                    Button {} label: { Label(OnboardingCopy.copy, systemImage: "doc.on.doc") }
                }
            }
            .buttonStyle(.bordered)
            #if os(iOS)
            .controlSize(.large)
            #endif
            .disabled(link == nil)
        }
        .animation(Theme.Motion.contentFade, value: code == nil)
        .task(id: account.id) { await load() }
    }

    private var codeTile: some View {
        ZStack {
            if let code {
                // One pixel per module, scaled without smoothing: crisp at any size.
                Image(decorative: code, scale: 1)
                    .interpolation(.none)
                    .resizable()
                    .scaledToFit()
                    .accessibilityLabel(Text(OnboardingCopy.codeLabel(account.address ?? account.displayTitle)))
                    .transition(.opacity)
            } else if failed {
                VStack(spacing: Theme.Spacing.m) {
                    Text(OnboardingCopy.codeFailed)
                        .font(.headline)
                        .foregroundStyle(.black)
                        .multilineTextAlignment(.center)
                    Button(OnboardingCopy.tryAgain) {
                        Task { await load() }
                    }
                }
            } else {
                ProgressView()
                    .tint(.black)
            }
        }
        .padding(Self.quietZone)
        .frame(width: Self.side, height: Self.side)
        // Always dark on white, as scanners expect, in light and dark mode alike.
        .background(.white, in: .rect(cornerRadius: 20, style: .continuous))
        .environment(\.colorScheme, .light)
        .shadow(color: .black.opacity(0.08), radius: 12, y: 4)
    }

    @ViewBuilder
    private func shareButton(_ link: String) -> some View {
        if let url = ContactCode.url(for: link) {
            ShareLink(item: url) {
                Label(OnboardingCopy.share, systemImage: "square.and.arrow.up")
            }
        } else {
            ShareLink(item: link) {
                Label(OnboardingCopy.share, systemImage: "square.and.arrow.up")
            }
        }
    }

    private func load() async {
        failed = false
        do {
            let link = try await model.messenger.contactLink(accountId: account.id)
            // A few hundred modules: quick enough to make here.
            guard let image = QRCode.image(for: link) else {
                failed = true
                return
            }
            self.link = link
            code = image
        } catch {
            failed = true
        }
    }

    #if os(macOS)
    private static let side: CGFloat = 220
    private static let quietZone: CGFloat = 14
    #else
    private static let side: CGFloat = 260
    private static let quietZone: CGFloat = 18
    #endif
}

/// Copies `text`, says "Copied" for two seconds, then offers to copy again. Both words and
/// both symbols hold their space, so the button never changes size mid-swap.
struct CopyButton: View {
    let text: String

    @State private var copies = 0
    @State private var isShowingCopied = false

    var body: some View {
        Button {
            Pasteboard.copy(text)
            isShowingCopied = true
            copies += 1
        } label: {
            Label {
                ZStack(alignment: .leading) {
                    Text(OnboardingCopy.copy).opacity(isShowingCopied ? 0 : 1)
                    Text(OnboardingCopy.copied).opacity(isShowingCopied ? 1 : 0)
                }
            } icon: {
                ZStack {
                    Image(systemName: "doc.on.doc").hidden()
                    Image(systemName: "checkmark").hidden()
                    Image(systemName: isShowingCopied ? "checkmark" : "doc.on.doc")
                        .contentTransition(.symbolEffect(.replace))
                }
            }
            .animation(Theme.Motion.flip, value: isShowingCopied)
        }
        .accessibilityLabel(Text(isShowingCopied ? OnboardingCopy.copied : OnboardingCopy.copy))
        #if os(iOS)
        .sensoryFeedback(.success, trigger: copies)
        #endif
        .task(id: copies) {
            guard copies > 0 else { return }
            try? await Task.sleep(for: .seconds(2))
            guard !Task.isCancelled else { return }
            isShowingCopied = false
        }
    }
}
