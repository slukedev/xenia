import XeniaCore
import SwiftUI

/// The first launch, with no accounts: Xenia, and the networks to add one from.
struct WelcomeView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        @Bindable var navigation = model.navigation
        NavigationStack {
            AddAccountView(isWelcome: true) { _ in }
        }
        #if os(macOS)
        .frame(minWidth: 480, minHeight: 560)
        #endif
        // An invitation opened from another app before there's an account.
        .sheet(item: $navigation.sheet) { sheet in
            SheetContent(sheet: sheet)
        }
    }
}

/// Add Account, from Settings or the welcome screen: Matrix or XMPP, as Mail asks which kind.
struct AddAccountSheet: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss

    #if os(macOS)
    @State private var network: Network?
    #endif

    var body: some View {
        #if os(macOS)
        // Pages in place of a navigation stack, whose title band and bottom bar a Mac sheet
        // doesn't want; Back returns to the networks.
        Group {
            if let network {
                SignInForm(network: network, done: added)
                    .environment(\.pageIsShown, Binding(get: { self.network != nil }, set: { if !$0 { self.network = nil } }))
            } else {
                MacNetworkChooser { network = $0 }
            }
        }
        .environment(\.closeSheet, dismiss)
        .macSheetSize()
        #else
        NavigationStack {
            AddAccountView(isWelcome: false, added: added)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel", role: .cancel) { dismiss() }
                    }
                }
        }
        #endif
    }

    private func added(_ account: AccountInfo) {
        dismiss()
        model.navigation.page = account.id
    }
}

/// A new account's sign-in form for its network.
private struct SignInForm: View {
    let network: Network
    let done: (AccountInfo) -> Void

    var body: some View {
        switch network {
        case .matrix: MatrixSignInForm(form: SignInModel(server: AppEnvironment.defaultServer), done: done)
        case .xmpp: XMPPSignInForm(form: XMPPSignInModel(), done: done)
        }
    }
}

#if os(macOS)
/// Add Account's first page on the Mac: the networks as rows, as Internet Accounts lists them.
private struct MacNetworkChooser: View {
    let choose: (Network) -> Void

    @Environment(\.closeSheet) private var closeSheet

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            MacSheetHeader(AccountsCopy.addAccount)
            VStack(spacing: 0) {
                ForEach([Network.matrix, .xmpp], id: \.self) { network in
                    if network != .matrix {
                        Divider().padding(.leading, Theme.Spacing.m + 32 + Theme.Spacing.m)
                    }
                    NetworkRow(network: network) { choose(network) }
                }
            }
            .background(.fill.quaternary, in: .rect(cornerRadius: 10, style: .continuous))
            .padding(.horizontal, MacSheetMetrics.margin)
            .padding(.top, Theme.Spacing.xs)
            MacSheetBar {
                EmptyView()
            } actions: {
                SheetCancelButton { closeSheet?() }
            }
        }
    }
}

private struct NetworkRow: View {
    let network: Network
    let action: () -> Void

    @State private var isHovering = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: Theme.Spacing.m) {
                NetworkGlyph(network: network, side: 32)
                Text(AccountsCopy.networkName(network))
                    .font(.body.weight(.medium))
                Spacer(minLength: 0)
                Image(systemName: "chevron.forward")
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(.tertiary)
            }
            .padding(.horizontal, Theme.Spacing.m)
            .padding(.vertical, Theme.Spacing.s)
            .background(isHovering ? AnyShapeStyle(.fill.quaternary) : AnyShapeStyle(.clear))
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .onHover { hovering in
            withAnimation(Theme.Motion.hover) { isHovering = hovering }
        }
    }
}
#endif

/// The networks to add an account from, each pushing its own sign-in.
struct AddAccountView: View {
    let isWelcome: Bool
    let added: (AccountInfo) -> Void

    var body: some View {
        Form {
            if isWelcome {
                Section {
                    VStack(spacing: Theme.Spacing.m) {
                        Image("Logo")
                            .resizable()
                            .frame(width: 76, height: 76)
                            .clipShape(.rect(cornerRadius: 76 * 0.225, style: .continuous))
                            .shadow(color: .black.opacity(0.12), radius: 8, y: 4)
                            .accessibilityHidden(true)
                        Text(AccountsCopy.welcomeTitle)
                            .font(.largeTitle.bold())
                            .accessibilityAddTraits(.isHeader)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, Theme.Spacing.l)
                    .listRowBackground(Color.clear)
                }
            }
            Section {
                ForEach([Network.matrix, .xmpp], id: \.self) { network in
                    NavigationLink(value: network) {
                        HStack(spacing: Theme.Spacing.m) {
                            NetworkGlyph(network: network, side: 36)
                            Text(AccountsCopy.networkName(network))
                                .font(.title3.weight(.semibold))
                        }
                        .padding(.vertical, Theme.Spacing.xxs)
                    }
                }
            } header: {
                if isWelcome { Text(AccountsCopy.addAccount) }
            }
        }
        .formStyle(.grouped)
        .navigationTitle(isWelcome ? "" : AccountsCopy.addAccount)
        .inlineTitle()
        .navigationDestination(for: Network.self) { network in
            SignInForm(network: network, done: added)
        }
    }
}

/// Sign In Again for an account its server signed out: the same form, with who it is filled in.
struct SignInAgainView: View {
    let accountID: AccountId

    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    /// Signing in with the password in iCloud Keychain first; the form shows only if that can't.
    @State private var tryingSaved = true

    var body: some View {
        #if os(macOS)
        form
            .environment(\.closeSheet, dismiss)
            .macSheetSize()
            .onChange(of: model.account(accountID) == nil) { _, removed in
                if removed { dismiss() }
            }
        #else
        NavigationStack {
            form
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel", role: .cancel) { dismiss() }
                    }
                }
        }
        .onChange(of: model.account(accountID) == nil) { _, removed in
            if removed { dismiss() }
        }
        #endif
    }

    @ViewBuilder
    private var form: some View {
        if tryingSaved {
            ProgressView(AccountsCopy.signingIn)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .task {
                    if await model.signInAgainFromCloud(accountID) {
                        dismiss()
                    } else {
                        tryingSaved = false
                    }
                }
        } else if let account = model.account(accountID) {
            switch account.network {
            case .matrix:
                MatrixSignInForm(
                    form: SignInModel(
                        server: account.server ?? AppEnvironment.defaultServer,
                        purpose: .again(accountID),
                        username: account.address ?? ""
                    )
                ) { _ in dismiss() }
            case .xmpp:
                XMPPSignInForm(form: XMPPSignInModel(purpose: .again(accountID), address: account.address ?? "")) { _ in dismiss() }
            }
        }
    }
}

/// A network's mark: Matrix's bracketed m, XMPP's speech bubbles.
struct NetworkGlyph: View {
    let network: Network
    let side: CGFloat

    var body: some View {
        Group {
            switch network {
            case .matrix:
                Text(verbatim: "[m]")
                    .font(.system(size: side * 0.42, weight: .bold, design: .monospaced))
                    .foregroundStyle(.white)
                    .frame(width: side, height: side)
                    .background(Color(white: 0.12).gradient, in: .rect(cornerRadius: side * 0.24, style: .continuous))
            case .xmpp:
                Image(systemName: "bubble.left.and.bubble.right.fill")
                    .font(.system(size: side * 0.44, weight: .semibold))
                    .foregroundStyle(.white)
                    .frame(width: side, height: side)
                    .background(Color.blue.gradient, in: .rect(cornerRadius: side * 0.24, style: .continuous))
            }
        }
        .accessibilityHidden(true)
    }
}

// MARK: - Matrix

/// Matrix sign-in: username and password first, the server one tap away and checked live.
struct MatrixSignInForm: View {
    @State var form: SignInModel
    let done: (AccountInfo) -> Void

    @Environment(AppModel.self) private var model
    @FocusState private var focus: Field?
    @State private var signedIn = 0

    enum Field { case username, password, server }

    var body: some View {
        SignInPage(network: .matrix, error: form.error, isSigningIn: form.isSigningIn, canSubmit: form.canSubmit, submit: submit) {
            FieldCard {
                FieldRow(label: AccountsCopy.username) {
                    TextField(AccountsCopy.matrixAddressPrompt, text: $form.username)
                        .textContentType(.username)
                        .focused($focus, equals: .username)
                        .onSubmit { focus = .password }
                        .submitLabel(.next)
                        .signInFieldStyle()
                        .disabled(form.isAccountFixed)
                }
                Divider().padding(.leading, Theme.Spacing.l)
                FieldRow(label: AccountsCopy.password) {
                    SecureField(AccountsCopy.required, text: $form.password)
                        .textContentType(.password)
                        .focused($focus, equals: .password)
                        .onSubmit(submit)
                        .submitLabel(.go)
                }
            }
            if !form.isAccountFixed {
                ServerCard(form: form, focus: $focus)
                    .padding(.top, Theme.Spacing.xl)
            }
        } footer: {
            if !form.isAccountFixed {
                Link(destination: URL(string: "https://matrix.org/try-matrix/")!) {
                    Text(AccountsCopy.findServer)
                        .font(.footnote)
                        .foregroundStyle(.tint)
                }
                .buttonStyle(.plain)
            }
        }
        .sensoryFeedback(.success, trigger: signedIn)
        .task(id: form.server) {
            await form.checkServer(with: model.messenger)
        }
        .defaultFocus($focus, form.isAccountFixed ? .password : .username)
    }

    private func submit() {
        guard form.canSubmit else { return }
        focus = nil
        Task {
            guard let account = await form.signIn(model: model) else { return }
            signedIn += 1
            done(account)
        }
    }
}

// MARK: - XMPP

/// XMPP sign-in: an address and a password, the server found from the address.
struct XMPPSignInForm: View {
    @State var form: XMPPSignInModel
    let done: (AccountInfo) -> Void

    @Environment(AppModel.self) private var model
    @FocusState private var focus: Field?
    @State private var signedIn = 0
    @State private var creating: SignUpPrefill?
    @State private var usingCode = false
    @State private var code: String?

    enum Field { case address, password }

    #if os(macOS)
    @Environment(\.closeSheet) private var closeSheet
    #endif

    var body: some View {
        #if os(macOS)
        // A Mac sheet has no navigation stack: Create Account takes this page's place.
        if let creating, closeSheet != nil {
            CreateAccountForm(form: CreateAccountModel(prefill: creating), done: done)
                .environment(\.pageIsShown, Binding(get: { self.creating != nil }, set: { if !$0 { self.creating = nil } }))
        } else {
            page
        }
        #else
        page
        #endif
    }

    private var page: some View {
        SignInPage(network: .xmpp, error: form.error, isSigningIn: form.isSigningIn, canSubmit: form.canSubmit, submit: submit) {
            FieldCard {
                FieldRow(label: AccountsCopy.address) {
                    TextField(AccountsCopy.addressPrompt, text: $form.address)
                        .textContentType(.username)
                        .focused($focus, equals: .address)
                        .onSubmit { focus = .password }
                        .submitLabel(.next)
                        .signInFieldStyle()
                        #if os(iOS)
                        .keyboardType(.emailAddress)
                        #endif
                        .disabled(form.isAccountFixed)
                }
                Divider().padding(.leading, Theme.Spacing.l)
                FieldRow(label: AccountsCopy.password) {
                    SecureField(AccountsCopy.required, text: $form.password)
                        .textContentType(.password)
                        .focused($focus, equals: .password)
                        .onSubmit(submit)
                        .submitLabel(.go)
                }
            }
            if let server = form.server {
                VStack(alignment: .leading, spacing: Theme.Spacing.s) {
                    FieldCard {
                        FieldRow(label: AccountsCopy.server) {
                            HStack(spacing: Theme.Spacing.s) {
                                Text(server)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                ServerStatusGlyph(check: form.serverCheck)
                            }
                        }
                    }
                    if case .problem(let message, _) = form.serverCheck {
                        Text(message)
                            .foregroundStyle(.red)
                            .font(.footnote)
                            .padding(.horizontal, Theme.Spacing.l)
                            .fixedSize(horizontal: false, vertical: true)
                            .transition(.opacity)
                    }
                }
                // The check answers a moment after typing stops: its mark and words fade in.
                .animation(Theme.Motion.contentFade, value: form.serverCheck)
                .padding(.top, Theme.Spacing.xl)
                .transition(.opacity)
            }
        } footer: {
            if !form.isAccountFixed {
                XMPPOnboardingButtons {
                    creating = SignUpPrefill(server: form.server ?? "")
                } useCode: {
                    focus = nil
                    usingCode = true
                }
            }
        }
        .animation(Theme.Motion.contentFade, value: form.server)
        .sensoryFeedback(.success, trigger: signedIn)
        // Keyed by the domain: editing it cancels the check of the one before.
        .task(id: form.server) {
            await form.checkServer(with: model.messenger)
        }
        .defaultFocus($focus, form.isAccountFixed ? .password : .address)
        .navigationDestination(item: $creating) { prefill in
            CreateAccountForm(form: CreateAccountModel(prefill: prefill), done: done)
        }
        .sheet(isPresented: $usingCode, onDismiss: followCode) {
            CodeSheet { raw in
                code = raw
                usingCode = false
            }
        }
    }

    /// Once the code's sheet is gone: an invitation to make an account continues here; anything
    /// else (a contact to add, a chat to open) goes to the app, which closes Add Account to ask.
    private func followCode() {
        guard let raw = code, let parsed = OnboardingRoute.parse(raw) else { return }
        code = nil
        let accounts = model.accounts.filter { $0.network == .xmpp && $0.isSignedIn }.map(\.id)
        if case .createAccount(let prefill) = OnboardingRoute.route(parsed.link, raw: parsed.raw, accounts: accounts) {
            creating = prefill
        } else {
            Task { await model.links.openOnboarding(parsed.raw) }
        }
    }

    private func submit() {
        guard form.canSubmit else { return }
        focus = nil
        Task {
            guard let account = await form.signIn(model: model) else { return }
            signedIn += 1
            done(account)
        }
    }
}

/// Create Account, and an invitation's code: scanned on iPhone; pasted, dropped or read from an
/// image on the Mac.
private struct XMPPOnboardingButtons: View {
    let createAccount: () -> Void
    let useCode: () -> Void

    var body: some View {
        #if os(iOS)
        VStack(spacing: Theme.Spacing.m) {
            Button(AccountsCopy.createAccount, action: createAccount)
            Button(AccountsCopy.scanCode, systemImage: "qrcode.viewfinder", action: useCode)
        }
        .font(.footnote)
        .buttonStyle(.borderless)
        #else
        // Links, as Matrix's "Find a server" is: a borderless button on the Mac reads as text.
        HStack(spacing: Theme.Spacing.l) {
            Button(AccountsCopy.createAccount, action: createAccount)
            Button(OnboardingCopy.useInvitation, action: useCode)
        }
        .font(.footnote)
        .buttonStyle(.plain)
        .foregroundStyle(.tint)
        #endif
    }
}

// MARK: - Shared form pieces

/// A sign-in page: the network's mark, the fields, what went wrong, and Sign In (or the
/// page's own action).
struct SignInPage<Fields: View, Footer: View>: View {
    let network: Network
    var title: String?
    var submitTitle = AccountsCopy.signIn
    let error: String?
    let isSigningIn: Bool
    let canSubmit: Bool
    let submit: () -> Void
    @ViewBuilder let fields: Fields
    @ViewBuilder let footer: Footer

    #if os(macOS)
    @Environment(\.closeSheet) private var closeSheet
    @Environment(\.pageIsShown) private var pageIsShown
    #endif

    private var pageTitle: String { title ?? AccountsCopy.networkName(network) }

    var body: some View {
        #if os(macOS)
        // As a Mac sheet sets it: the title and mark leading at the top, the buttons at the
        // bottom trailing. In the welcome window the window's own toolbar goes back.
        VStack(spacing: 0) {
            if closeSheet != nil {
                scroll.sheetFittedHeight()
            } else {
                scroll
            }
            MacSheetBar {
                if let pageIsShown {
                    Button("Back") { pageIsShown.wrappedValue = false }
                }
            } actions: {
                if let closeSheet {
                    SheetCancelButton { closeSheet() }
                }
                SignInButton(title: submitTitle, isSigningIn: isSigningIn, canSubmit: canSubmit, action: submit)
            }
        }
        .navigationTitle("")
        .sensoryFeedback(trigger: error) { _, new in new == nil ? nil : .error }
        #else
        ScrollView {
            VStack(spacing: 0) {
                NetworkGlyph(network: network, side: 64)
                    .shadow(color: .black.opacity(0.12), radius: 8, y: 4)
                    .padding(.bottom, Theme.Spacing.xl)
                fields
                errorLabel
                footer
                    .padding(.top, Theme.Spacing.l)
            }
            .frame(maxWidth: 440)
            .frame(maxWidth: .infinity)
            .padding(.horizontal, Theme.Spacing.l)
            .padding(.vertical, Theme.Spacing.xl)
            .animation(Theme.Motion.contentFade, value: error)
        }
        .scrollDismissesKeyboard(.interactively)
        .scrollBounceBehavior(.basedOnSize)
        .background(Color.groupedBackground)
        .navigationTitle(pageTitle)
        .inlineTitle()
        .sensoryFeedback(trigger: error) { _, new in new == nil ? nil : .error }
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                SignInButton(title: submitTitle, isSigningIn: isSigningIn, canSubmit: canSubmit, action: submit)
            }
        }
        #endif
    }

    #if os(macOS)
    private var scroll: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                MacSheetHeader(title: pageTitle) {
                    NetworkGlyph(network: network, side: 40)
                }
                VStack(alignment: .leading, spacing: 0) {
                    fields
                    errorLabel
                    footer
                        .padding(.top, Theme.Spacing.l)
                }
                .padding(.horizontal, MacSheetMetrics.margin)
                .padding(.top, Theme.Spacing.s)
            }
            .animation(Theme.Motion.contentFade, value: error)
        }
        .scrollBounceBehavior(.basedOnSize)
    }
    #endif

    @ViewBuilder
    private var errorLabel: some View {
        if let error {
            Label(error, systemImage: "exclamationmark.circle.fill")
                .font(.footnote)
                .foregroundStyle(.red)
                .multilineTextAlignment(.leading)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.top, Theme.Spacing.l)
                .padding(.horizontal, Theme.Spacing.l)
                .transition(.opacity)
        }
    }
}

struct FieldCard<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View {
        VStack(spacing: 0) { content }
            .background(cardFill, in: .rect(cornerRadius: cardRadius, style: .continuous))
    }

    /// On the Mac the sheet is the window's own color, so a cell color vanishes into it: a
    /// quiet fill groups the fields as System Settings does.
    private var cardFill: AnyShapeStyle {
        #if os(macOS)
        AnyShapeStyle(.fill.quaternary)
        #else
        AnyShapeStyle(Color.groupedCell)
        #endif
    }

    private var cardRadius: CGFloat {
        #if os(macOS)
        10
        #else
        26
        #endif
    }
}

struct FieldRow<Field: View>: View {
    let label: String
    @ViewBuilder let field: Field

    var body: some View {
        HStack(spacing: Theme.Spacing.s) {
            Text(label)
                .frame(width: labelWidth, alignment: .leading)
            field
                .textFieldStyle(.plain)
        }
        .padding(.horizontal, Theme.Spacing.l)
        .frame(minHeight: rowHeight)
    }

    private var labelWidth: CGFloat {
        #if os(macOS)
        76
        #else
        96
        #endif
    }

    private var rowHeight: CGFloat {
        #if os(macOS)
        34
        #else
        52
        #endif
    }
}

private struct ServerCard: View {
    @Bindable var form: SignInModel
    var focus: FocusState<MatrixSignInForm.Field?>.Binding

    var body: some View {
        VStack(alignment: .leading, spacing: Theme.Spacing.s) {
            FieldCard {
                if form.isEditingServer {
                    FieldRow(label: AccountsCopy.server) {
                        TextField(AppEnvironment.defaultServer, text: $form.server)
                            .textContentType(.URL)
                            .focused(focus, equals: .server)
                            .onSubmit { form.isEditingServer = false }
                            .signInFieldStyle()
                            #if os(iOS)
                            .keyboardType(.URL)
                            #endif
                    }
                } else {
                    Button {
                        form.isEditingServer = true
                        focus.wrappedValue = .server
                    } label: {
                        FieldRow(label: AccountsCopy.server) {
                            HStack(spacing: Theme.Spacing.s) {
                                Spacer(minLength: 0)
                                ServerStatusGlyph(check: form.serverCheck)
                                Text(form.serverDisplay)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                                Image(systemName: "chevron.forward")
                                    .font(.footnote.weight(.semibold))
                                    .foregroundStyle(.tertiary)
                            }
                        }
                        .contentShape(.rect)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(Text("Server, \(form.serverDisplay)"))
                    .accessibilityHint(Text("Changes the server"))
                }
            }
            if case .problem(let message, _) = form.serverCheck {
                Text(message)
                    .foregroundStyle(.red)
                    .font(.footnote)
                    .padding(.horizontal, Theme.Spacing.l)
                    .fixedSize(horizontal: false, vertical: true)
                    .transition(.opacity)
            }
        }
        // The check answers a moment after typing stops: its mark and words fade in.
        .animation(Theme.Motion.contentFade, value: form.serverCheck)
        .onChange(of: focus.wrappedValue) { _, field in
            if field != .server, !form.server.trimmingCharacters(in: .whitespaces).isEmpty {
                form.isEditingServer = false
            }
        }
    }
}

private struct ServerStatusGlyph: View {
    let check: SignInModel.ServerCheck

    var body: some View {
        switch check {
        case .idle:
            EmptyView()
        case .checking:
            ProgressView()
                .controlSize(.small)
                .accessibilityLabel(Text("Checking the server"))
        case .ready:
            Image(systemName: "checkmark.circle.fill")
                .foregroundStyle(.green)
                .accessibilityLabel(Text("Server ready"))
        case .problem:
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(.orange)
                .accessibilityLabel(Text("Server problem"))
        }
    }
}

private struct SignInButton: View {
    let title: String
    let isSigningIn: Bool
    let canSubmit: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            ZStack {
                Text(title).opacity(isSigningIn ? 0 : 1)
                if isSigningIn {
                    ProgressView()
                        .controlSize(.small)
                }
            }
            .animation(Theme.Motion.contentFade, value: isSigningIn)
        }
        #if os(iOS)
        .buttonStyle(.glassProminent)
        #else
        .buttonStyle(.borderedProminent)
        #endif
        .disabled(!canSubmit)
        .keyboardShortcut(.defaultAction)
        .accessibilityLabel(Text(title))
    }
}

extension View {
    func signInFieldStyle() -> some View {
        self
            .autocorrectionDisabled()
            #if os(iOS)
            .textInputAutocapitalization(.never)
            #endif
    }
}

#Preview("Welcome") {
    WelcomeView()
        .environment(AppModel())
}
