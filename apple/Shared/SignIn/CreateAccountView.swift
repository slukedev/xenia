import Observation
import SwiftUI
import XeniaCore

/// Create Account on an XMPP server: the server, a username and a password, or an invitation
/// that fixes the server (and sometimes the username).
@Observable
final class CreateAccountModel {
    struct Problem: Equatable {
        /// The field it's about; nil when it's about no one field.
        var field: SignUpField?
        var message: String
    }

    let prefill: SignUpPrefill

    // Editing a field takes away what was said about it: it was about what was there before.
    var server: String {
        didSet { if server != oldValue { clear([.server]) } }
    }
    var username: String {
        didSet { if username != oldValue { clear([.username]) } }
    }
    var password = "" {
        didSet { if password != oldValue { clear([.password]) } }
    }
    private(set) var isCreating = false
    private(set) var problem: Problem?

    init(prefill: SignUpPrefill) {
        self.prefill = prefill
        server = prefill.server
        username = prefill.username ?? ""
    }

    /// An invitation is for its own server, and sometimes for one name on it.
    var isServerFixed: Bool { prefill.link != nil && !prefill.server.isEmpty }
    var isUsernameFixed: Bool { prefill.link != nil && prefill.username != nil }
    var hasInvitation: Bool { prefill.link != nil }

    var trimmedServer: String { server.trimmingCharacters(in: .whitespaces) }

    var canSubmit: Bool {
        !isCreating
            && !username.trimmingCharacters(in: .whitespaces).isEmpty
            && !password.isEmpty
            && (hasInvitation || !trimmedServer.isEmpty)
    }

    func message(for field: SignUpField) -> String? {
        guard let problem, problem.field == field else { return nil }
        return problem.message
    }

    /// What went wrong that isn't about one field.
    var generalMessage: String? {
        guard let problem, problem.field == nil else { return nil }
        return problem.message
    }

    private func clear(_ fields: Set<SignUpField>) {
        guard let field = problem?.field, fields.contains(field) else { return }
        problem = nil
    }

    func create(model: AppModel) async -> AccountInfo? {
        guard canSubmit else { return nil }
        isCreating = true
        problem = nil
        let name = username.trimmingCharacters(in: .whitespaces)
        let credentials: AccountCredentials = if let link = prefill.link {
            .xmppInviteLink(link: link, username: name, password: password)
        } else {
            .xmppSignUp(server: trimmedServer, username: name, password: password, inviteToken: nil)
        }
        defer { isCreating = false }
        do {
            return try await model.addAccount(credentials, appearance: nil)
        } catch {
            problem = Problem(field: SignUpField.of(error), message: AccountsCopy.addError(error, network: .xmpp))
            return nil
        }
    }
}

/// Create Account, laid out like the sign-in: the server first, then the name and password,
/// with Create where Sign In would be. What the server refuses shows under the field it's about.
struct CreateAccountForm: View {
    @State var form: CreateAccountModel
    let done: (AccountInfo) -> Void

    @Environment(AppModel.self) private var model
    @FocusState private var focus: Field?
    @State private var created = 0

    enum Field { case server, username, password }

    var body: some View {
        SignInPage(
            network: .xmpp,
            title: AccountsCopy.createAccount,
            submitTitle: OnboardingCopy.create,
            error: form.generalMessage,
            isSigningIn: form.isCreating,
            canSubmit: form.canSubmit,
            submit: submit
        ) {
            VStack(spacing: 0) {
                FieldCard {
                    FieldRow(label: AccountsCopy.server) {
                        if form.isServerFixed {
                            Text(form.server)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .truncationMode(.middle)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        } else {
                            TextField(OnboardingCopy.serverPrompt, text: $form.server)
                                .textContentType(.URL)
                                .focused($focus, equals: .server)
                                .onSubmit { focus = .username }
                                .submitLabel(.next)
                                .signInFieldStyle()
                                #if os(iOS)
                                .keyboardType(.URL)
                                #endif
                        }
                    }
                    if form.hasInvitation {
                        Divider().padding(.leading, Theme.Spacing.l)
                        FieldRow(label: OnboardingCopy.invitation) {
                            HStack {
                                Spacer(minLength: 0)
                                Image(systemName: form.message(for: .invitation) == nil ? "checkmark.seal.fill" : "exclamationmark.triangle.fill")
                                    .foregroundStyle(form.message(for: .invitation) == nil ? Color.green : Color.orange)
                                    .contentTransition(.symbolEffect(.replace))
                                    .accessibilityHidden(true)
                            }
                        }
                        .accessibilityElement(children: .combine)
                    }
                }
                FieldProblem(message: form.message(for: .server) ?? form.message(for: .invitation))

                FieldCard {
                    FieldRow(label: AccountsCopy.username) {
                        HStack(spacing: 0) {
                            TextField(OnboardingCopy.usernamePrompt, text: $form.username)
                                .textContentType(.username)
                                .focused($focus, equals: .username)
                                .onSubmit { focus = .password }
                                .submitLabel(.next)
                                .signInFieldStyle()
                                .disabled(form.isUsernameFixed)
                                .fixedSize(horizontal: !form.username.isEmpty, vertical: false)
                            if !form.trimmedServer.isEmpty, !form.username.isEmpty {
                                Text(verbatim: "@" + form.trimmedServer)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                                    .accessibilityHidden(true)
                            }
                            Spacer(minLength: 0)
                        }
                    }
                    Divider().padding(.leading, Theme.Spacing.l)
                    FieldRow(label: AccountsCopy.password) {
                        SecureField(AccountsCopy.required, text: $form.password)
                            .textContentType(.newPassword)
                            .focused($focus, equals: .password)
                            .onSubmit(submit)
                            .submitLabel(.go)
                    }
                }
                .padding(.top, Theme.Spacing.xl)
                FieldProblem(message: form.message(for: .username) ?? form.message(for: .password))
            }
            .animation(Theme.Motion.contentFade, value: form.problem)
        } footer: {
            EmptyView()
        }
        .sensoryFeedback(.success, trigger: created)
        .sensoryFeedback(trigger: form.problem) { _, new in new?.field == nil ? nil : .error }
        .defaultFocus($focus, defaultField)
        .onChange(of: form.problem) { _, problem in
            switch problem?.field {
            case .server?: if !form.isServerFixed { focus = .server }
            case .username?: if !form.isUsernameFixed { focus = .username }
            case .password?: focus = .password
            case .invitation?, nil: break
            }
        }
    }

    private var defaultField: Field {
        if form.trimmedServer.isEmpty, !form.isServerFixed { return .server }
        return form.isUsernameFixed ? .password : .username
    }

    private func submit() {
        guard form.canSubmit else { return }
        focus = nil
        Task {
            guard let account = await form.create(model: model) else { return }
            created += 1
            if let contact = form.prefill.contactLink {
                model.links.redeem(contact, in: account.id)
            }
            done(account)
        }
    }
}

/// What the server said about the field above, in red, under its card.
private struct FieldProblem: View {
    let message: String?

    var body: some View {
        if let message {
            Text(message)
                .font(.footnote)
                .foregroundStyle(.red)
                .frame(maxWidth: .infinity, alignment: .leading)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, Theme.Spacing.l)
                .padding(.top, Theme.Spacing.s)
                .transition(.opacity)
        }
    }
}

/// Create Account on its own, for an invitation opened from a link or another app.
struct CreateAccountSheet: View {
    let prefill: SignUpPrefill

    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        #if os(macOS)
        form
            .environment(\.closeSheet, dismiss)
            .macSheetSize()
        #else
        NavigationStack {
            form
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel", role: .cancel) { dismiss() }
                    }
                }
        }
        #endif
    }

    private var form: some View {
        CreateAccountForm(form: CreateAccountModel(prefill: prefill)) { account in
            // From the welcome screen, the first account swaps it for the app: the sheet's
            // state goes too, so the app doesn't open it again.
            model.navigation.sheet = nil
            dismiss()
            model.navigation.page = account.id
        }
    }
}
