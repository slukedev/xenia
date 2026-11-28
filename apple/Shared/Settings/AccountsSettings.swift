import XeniaCore
import SwiftUI

extension XeniaCore.Category: @retroactive Identifiable {}

// MARK: - Accounts

/// Every account, each saying where it stands, and Add Account.
struct AccountsSection: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        Section {
            ForEach(model.accounts, id: \.id) { account in
                #if os(iOS)
                NavigationLink {
                    AccountPage(accountID: account.id)
                } label: {
                    AccountRow(account: account)
                }
                #else
                AccountRow(account: account)
                #endif
            }
            .onMove(perform: move)
            Button(AccountsCopy.addAccount) { model.navigation.sheet = .addAccount }
        } header: {
            Text(AccountsCopy.accounts)
        }
    }

    private func move(from source: IndexSet, to destination: Int) {
        var ids = model.accounts.map(\.id)
        ids.move(fromOffsets: source, toOffset: destination)
        model.reorderAccounts(ids)
    }
}

/// An account in a list: its symbol on its color, its name and address, and its network (or
/// what needs doing).
struct AccountRow: View {
    let account: AccountInfo

    var body: some View {
        let status = AccountsCopy.status(account)
        LabeledContent {
            Text(status ?? AccountsCopy.networkName(account.network))
                .foregroundStyle(status == nil ? AnyShapeStyle(.secondary) : AnyShapeStyle(.ink(.orange)))
        } label: {
            Label {
                VStack(alignment: .leading, spacing: 1) {
                    Text(account.displayTitle)
                        .lineLimit(1)
                    if let address = account.address, address != account.displayTitle {
                        Text(address)
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }
            } icon: {
                SettingsIconTile(systemImage: account.symbolName, color: account.tint)
            }
        }
        .accessibilityElement(children: .combine)
    }
}

/// One account: who it is, how it looks, what only it has (Matrix's devices and chat backup),
/// and removing it.
struct AccountPage: View {
    let accountID: AccountId
    /// Pushed onto a stack (iPhone), it goes back once its account is gone; beside the list on
    /// the Mac, the list picks another.
    var isPushed = true

    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var signingIn = false
    #if os(iOS)
    @State private var resetting = false
    #endif

    var body: some View {
        Group {
            if let account = model.account(accountID) {
                Form {
                    Section { AccountHero(account: account) }
                    if account.needsSignIn {
                        Section {
                            Button(AccountsCopy.signInAgain) { signingIn = true }
                        } footer: {
                            Text(AccountsCopy.signedOutMessage(account.signOutReason))
                        }
                    }
                    AccountLookSection(account: account)
                    if account.isSignedIn, account.capabilities.displayName {
                        Section { DisplayNameRow(account: account) }
                    }
                    if account.isSignedIn, account.network == .xmpp {
                        Section { ShareContactRow(account: account) }
                    }
                    securitySection(account)
                    if account.isSignedIn, account.capabilities.notificationKeywords {
                        KeywordsSection(account: account)
                    }
                    if account.isSignedIn, account.capabilities.blocking {
                        blockedSection(account)
                    }
                    if account.network == .matrix {
                        CloudSection(account: account)
                    }
                    AccountAboutSection(account: account)
                    RemoveAccountSection(account: account) { if isPushed { dismiss() } }
                }
                .formStyle(.grouped)
                .navigationTitle(account.displayTitle)
                .inlineTitle()
            } else {
                // Removed meanwhile: the page goes back.
                Color.clear.onAppear { if isPushed { dismiss() } }
            }
        }
        .environment(\.accountID, accountID)
        .sheet(isPresented: $signingIn) { SignInAgainView(accountID: accountID) }
        #if os(iOS)
        .sheet(isPresented: $resetting) { ResetEncryptionView().environment(\.accountID, accountID) }
        #endif
        .task {
            if model.account(accountID)?.capabilities.sessions == true, model.devices[accountID] == nil {
                model.refreshDevices(for: accountID)
            }
        }
    }

    @ViewBuilder
    private func securitySection(_ account: AccountInfo) -> some View {
        let can = account.capabilities
        if account.isSignedIn, can.sessions || can.keyBackup {
            #if os(iOS)
            Section {
                if can.sessions {
                    NavigationLink {
                        Form {
                            DevicesSections(resetEncryption: { resetting = true })
                        }
                        .refreshable { model.refreshDevices(for: accountID) }
                        .settingsPage("Devices")
                        .environment(\.accountID, accountID)
                    } label: {
                        let verified = model.encryption[accountID]?.isDeviceVerified
                        SettingsRowLabel(
                            title: "Devices", systemImage: "laptopcomputer.and.iphone", tint: .indigo,
                            value: verified.map { SettingsCopy.verifiedValue($0) },
                            valueTone: verified == false ? .warning : .secondary
                        )
                    }
                }
                if can.keyBackup {
                    NavigationLink {
                        ChatBackupView().environment(\.accountID, accountID)
                    } label: {
                        let backup = model.encryption[accountID]?.backup
                        SettingsRowLabel(
                            title: "Chat Backup", systemImage: "lock.icloud.fill", tint: .teal,
                            value: SettingsCopy.backupValue(backup),
                            valueTone: backup == .off || backup == .needsKey ? .warning : .secondary
                        )
                    }
                }
            } header: {
                Text("Security")
            }
            #else
            MacAccountSecurity(accountID: accountID, showsDevices: can.sessions, showsBackup: can.keyBackup)
            #endif
        }
    }

    @ViewBuilder
    private func blockedSection(_ account: AccountInfo) -> some View {
        #if os(iOS)
        Section {
            NavigationLink {
                Form { BlockedPeopleSections(account: account) }
                    .navigationTitle("Blocked")
                    .inlineTitle()
                    .environment(\.accountID, accountID)
            } label: {
                LabeledContent("Blocked People") {
                    if let value = SettingsCopy.blockedValue(model.blockedCounts[accountID]) { Text(value) }
                }
            }
        }
        #else
        BlockedPeopleSections(account: account)
        #endif
    }
}

/// How an account looks wherever it's named: its name, color, symbol and category.
struct AccountLookSection: View {
    let account: AccountInfo

    @Environment(AppModel.self) private var model
    @State private var name = ""
    @FocusState private var naming: Bool

    var body: some View {
        Section {
            LabeledContent(AccountsCopy.name) {
                TextField(AccountsCopy.name, text: $name, prompt: Text(account.displayName ?? account.address ?? ""))
                    .labelsHidden()
                    .multilineTextAlignment(.trailing)
                    .focused($naming)
                    .onSubmit(saveName)
                    .submitLabel(.done)
            }
            LabeledContent(AccountsCopy.color) {
                ColorChoices(selection: Binding(get: { account.color }, set: { save(color: $0) }))
            }
            SymbolChoices(
                symbols: AccountStyle.accountSymbols,
                tint: account.tint,
                selection: Binding(get: { account.symbolName }, set: { save(symbol: $0) })
            )
            CategoryPicker(account: account)
        } header: {
            Text(AccountsCopy.account)
        }
        .onAppear { name = account.name }
        .onChange(of: naming) { _, isNaming in if !isNaming { saveName() } }
    }

    private func appearance(name: String? = nil, color: UInt32? = nil, symbol: String? = nil) -> AccountAppearance {
        AccountAppearance(name: name ?? account.name, color: color ?? account.color, symbol: symbol ?? account.symbol)
    }

    private func saveName() {
        let trimmed = name.trimmingCharacters(in: .whitespaces)
        guard trimmed != account.name else { return }
        model.updateAccount(account.id, appearance: appearance(name: trimmed))
    }

    private func save(color: UInt32) {
        model.updateAccount(account.id, appearance: appearance(color: color))
    }

    private func save(symbol: String) {
        model.updateAccount(account.id, appearance: appearance(symbol: symbol))
    }
}

/// The palette's colors, the chosen one ringed.
struct ColorChoices: View {
    @Binding var selection: UInt32
    @State private var picks = 0

    var body: some View {
        HStack(spacing: Theme.Spacing.xs + 2) {
            ForEach(0..<Theme.personColors.count, id: \.self) { index in
                let value = UInt32(index)
                Button {
                    picks += 1
                    selection = value
                } label: {
                    Circle()
                        .fill(Theme.personColors[index].gradient)
                        .frame(width: 22, height: 22)
                        .padding(3)
                        .overlay {
                            if selection == value {
                                Circle().strokeBorder(Theme.personColors[index], lineWidth: 2)
                            }
                        }
                        .contentShape(.circle)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(Text(AccountsCopy.color))
                .accessibilityValue(Text(AccountsCopy.colorName(index)))
                .accessibilityAddTraits(selection == value ? .isSelected : [])
            }
        }
        #if os(iOS)
        .sensoryFeedback(.selection, trigger: picks)
        #endif
    }
}

/// Symbols to choose from, in a row that scrolls, the chosen one filled with the color.
struct SymbolChoices: View {
    let symbols: [String]
    let tint: Color
    @Binding var selection: String
    @State private var picks = 0

    var body: some View {
        ScrollView(.horizontal) {
            HStack(spacing: Theme.Spacing.s) {
                ForEach(symbols, id: \.self) { symbol in
                    let isSelected = selection == symbol
                    Button {
                        picks += 1
                        selection = symbol
                    } label: {
                        Image(systemName: symbol)
                            .font(.system(size: 15, weight: .semibold))
                            .foregroundStyle(isSelected ? AnyShapeStyle(.white) : AnyShapeStyle(tint))
                            .frame(width: 36, height: 36)
                            .background(isSelected ? AnyShapeStyle(tint.gradient) : AnyShapeStyle(.fill.tertiary), in: .circle)
                            .contentShape(.circle)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(Text(AccountsCopy.symbol))
                    .accessibilityAddTraits(isSelected ? .isSelected : [])
                }
            }
            .padding(.vertical, Theme.Spacing.xxs)
        }
        .scrollIndicators(.hidden)
        #if os(iOS)
        .sensoryFeedback(.selection, trigger: picks)
        #endif
    }
}

/// The category an account is in, or none, with New Category… at the end.
struct CategoryPicker: View {
    let account: AccountInfo
    /// The row's name: the account's when listing several, otherwise "Category".
    var title: String?

    @Environment(AppModel.self) private var model
    @State private var naming = false
    @State private var newName = ""

    var body: some View {
        Menu {
            Picker(AccountsCopy.category, selection: Binding(
                get: { account.categoryId },
                set: { model.setCategory($0, for: account.id) }
            )) {
                Text(AccountsCopy.noCategory).tag(String?.none)
                ForEach(model.organize.categories) { category in
                    Label(category.name, systemImage: category.symbolName).tag(String?.some(category.id))
                }
            }
            .pickerStyle(.inline)
            Section {
                Button(AccountsCopy.newCategory, systemImage: "plus") { naming = true }
            }
        } label: {
            LabeledContent(title ?? AccountsCopy.category) {
                HStack(spacing: Theme.Spacing.xs) {
                    Text(model.category(account.categoryId)?.name ?? AccountsCopy.noCategory)
                    Image(systemName: "chevron.up.chevron.down")
                        .font(.caption2.weight(.semibold))
                }
                .foregroundStyle(.secondary)
            }
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .alert(OrganizeCopy.newCategoryTitle, isPresented: $naming) {
            TextField(OrganizeCopy.categoryName, text: $newName)
            Button(OrganizeCopy.cancel, role: .cancel) { newName = "" }
            Button(AccountsCopy.addCategory) { add() }
        }
    }

    private func add() {
        let name = newName.trimmingCharacters(in: .whitespaces)
        newName = ""
        guard !name.isEmpty else { return }
        let color = OrganizeChoices.nextColor(after: model.organize.categories)
        let id = account.id
        Task {
            do {
                _ = try await model.addCategory(name: name, color: color, symbol: AccountStyle.categorySymbols[1], for: id)
            } catch {
                model.presentError(Copy.error(error))
            }
        }
    }
}

/// Picks for new categories.
enum OrganizeChoices {
    /// A color no category has yet, or the next in turn.
    static func nextColor(after categories: [XeniaCore.Category]) -> UInt32 {
        let count = Theme.personColors.count
        let used = Set(categories.map { Int($0.color) % count })
        let free = [4, 2, 1, 6, 3, 7, 5, 0, 8].first { !used.contains($0) }
        return UInt32(free ?? categories.count % count)
    }
}

// MARK: - Organize

/// How the lists are laid out, the categories, and which account is in which.
struct OrganizeSections: View {
    @Environment(AppModel.self) private var model
    @State private var naming = false
    @State private var newName = ""
    @State private var editing: XeniaCore.Category?

    var body: some View {
        Section {
            HStack(spacing: Theme.Spacing.m) {
                ForEach([OrganizeMode.together, .byAccount], id: \.self) { mode in
                    ModeCard(mode: mode, isSelected: model.organize.mode == mode) {
                        model.setOrganizeMode(mode)
                    }
                }
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, Theme.Spacing.s)
        } footer: {
            Text(OrganizeCopy.modeFooter(model.organize.mode, accounts: model.accounts.count))
        }

        Section {
            ForEach(model.organize.categories) { category in
                categoryRow(category)
            }
            .onMove(perform: moveCategories)
            .onDelete { offsets in
                for index in offsets where model.organize.categories.indices.contains(index) {
                    model.removeCategory(model.organize.categories[index].id)
                }
            }
            addCategoryButton
        } header: {
            Text(AccountsCopy.categories)
        }

        if !model.organize.categories.isEmpty, !model.accounts.isEmpty {
            Section {
                ForEach(model.accounts, id: \.id) { account in
                    CategoryPicker(account: account, title: account.displayTitle)
                }
            } header: {
                Text(AccountsCopy.accounts)
            }
        }
    }

    @ViewBuilder
    private func categoryRow(_ category: XeniaCore.Category) -> some View {
        #if os(iOS)
        NavigationLink {
            CategoryEditor(categoryID: category.id)
        } label: {
            Label {
                Text(category.name)
            } icon: {
                SettingsIconTile(systemImage: category.symbolName, color: category.tint)
            }
        }
        #else
        HStack {
            Label {
                Text(category.name)
            } icon: {
                SettingsIconTile(systemImage: category.symbolName, color: category.tint)
            }
            Spacer()
            Button(OrganizeCopy.edit) { editing = category }
        }
        .sheet(item: $editing) { category in
            VStack(spacing: 0) {
                CategoryEditor(categoryID: category.id)
                Divider()
                HStack {
                    Spacer()
                    Button(OrganizeCopy.done) { editing = nil }
                        .keyboardShortcut(.defaultAction)
                }
                .padding(Theme.Spacing.l)
            }
            .frame(width: 420, height: 380)
        }
        #endif
    }

    /// Work and Personal offered while there are none; a name of your own any time.
    @ViewBuilder
    private var addCategoryButton: some View {
        if model.suggestedCategories.isEmpty {
            Button(AccountsCopy.addCategory) { naming = true }
                .alert(AccountsCopy.addCategory, isPresented: $naming) {
                    TextField(OrganizeCopy.categoryName, text: $newName)
                    Button(OrganizeCopy.cancel, role: .cancel) { newName = "" }
                    Button(OrganizeCopy.add) { add(newName, color: OrganizeChoices.nextColor(after: model.organize.categories), symbol: AccountStyle.categorySymbols[1]) }
                }
        } else {
            Menu(AccountsCopy.addCategory) {
                ForEach(model.suggestedCategories, id: \.kind) { suggestion in
                    Button(AccountsCopy.suggestion(suggestion.kind), systemImage: AccountStyle.symbol(for: suggestion.kind)) {
                        add(AccountsCopy.suggestion(suggestion.kind), color: suggestion.color, symbol: AccountStyle.symbol(for: suggestion.kind))
                    }
                }
                Divider()
                Button(AccountsCopy.newCategory, systemImage: "plus") { naming = true }
            }
            .alert(AccountsCopy.addCategory, isPresented: $naming) {
                TextField(OrganizeCopy.categoryName, text: $newName)
                Button(OrganizeCopy.cancel, role: .cancel) { newName = "" }
                Button(OrganizeCopy.add) { add(newName, color: OrganizeChoices.nextColor(after: model.organize.categories), symbol: AccountStyle.categorySymbols[1]) }
            }
        }
    }

    private func add(_ name: String, color: UInt32, symbol: String) {
        let trimmed = name.trimmingCharacters(in: .whitespaces)
        newName = ""
        guard !trimmed.isEmpty else { return }
        Task {
            do {
                _ = try await model.addCategory(name: trimmed, color: color, symbol: symbol)
            } catch {
                model.presentError(Copy.error(error))
            }
        }
    }

    private func moveCategories(from source: IndexSet, to destination: Int) {
        var ids = model.organize.categories.map(\.id)
        ids.move(fromOffsets: source, toOffset: destination)
        model.reorderCategories(ids)
    }
}

/// Together or By Account, each a small picture of the list it makes.
private struct ModeCard: View {
    let mode: OrganizeMode
    let isSelected: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            VStack(spacing: Theme.Spacing.s) {
                ModePreview(mode: mode)
                    .frame(width: 78, height: 120)
                    .overlay {
                        RoundedRectangle(cornerRadius: 14, style: .continuous)
                            .strokeBorder(isSelected ? AnyShapeStyle(.tint) : AnyShapeStyle(.separator), lineWidth: isSelected ? 2.5 : 1)
                    }
                Text(AccountsCopy.modeName(mode))
                    .font(.subheadline.weight(isSelected ? .semibold : .regular))
                    .foregroundStyle(isSelected ? AnyShapeStyle(.tint) : AnyShapeStyle(.primary))
                Image(systemName: isSelected ? "checkmark.circle.fill" : "circle")
                    .font(.title3)
                    .foregroundStyle(isSelected ? AnyShapeStyle(.tint) : AnyShapeStyle(.tertiary))
                    .contentTransition(.symbolEffect(.replace))
            }
            .frame(maxWidth: .infinity)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(AccountsCopy.modeName(mode)))
        .accessibilityAddTraits(isSelected ? [.isButton, .isSelected] : .isButton)
        #if os(iOS)
        .sensoryFeedback(.selection, trigger: isSelected)
        #endif
    }
}

/// A list in miniature: rows of faces and lines, wearing account badges when together, under a
/// row of tabs when by account.
private struct ModePreview: View {
    let mode: OrganizeMode

    private static let badgeColors: [Color] = [.indigo, .teal, .green, .indigo, .teal]

    var body: some View {
        VStack(alignment: .leading, spacing: 7) {
            Capsule().fill(.primary.opacity(0.7)).frame(width: 30, height: 4)
            ForEach(0..<5, id: \.self) { index in
                HStack(spacing: 5) {
                    Circle()
                        .fill(.fill.secondary)
                        .frame(width: 11, height: 11)
                        .overlay(alignment: .bottomTrailing) {
                            if mode == .together {
                                Circle().fill(Self.badgeColors[index]).frame(width: 5, height: 5)
                            }
                        }
                    VStack(alignment: .leading, spacing: 2) {
                        Capsule().fill(.fill.secondary).frame(width: 30, height: 3)
                        Capsule().fill(.fill.tertiary).frame(width: 40, height: 3)
                    }
                }
            }
            Spacer(minLength: 0)
            if mode == .byAccount {
                HStack(spacing: 4) {
                    ForEach(0..<3, id: \.self) { index in
                        Circle().fill(index == 0 ? AnyShapeStyle(.tint) : AnyShapeStyle(.fill.secondary)).frame(width: 5, height: 5)
                    }
                }
                .padding(.horizontal, 6)
                .padding(.vertical, 3)
                .background(.fill.tertiary, in: .capsule)
                .frame(maxWidth: .infinity)
            }
        }
        .padding(8)
        .background(.background, in: .rect(cornerRadius: 14, style: .continuous))
        .accessibilityHidden(true)
    }
}

/// A category: its name, color and symbol, and deleting it.
struct CategoryEditor: View {
    let categoryID: String

    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var confirmingDelete = false

    var body: some View {
        if let category = model.category(categoryID) {
            Form {
                Section {
                    TextField(OrganizeCopy.categoryName, text: $name)
                        .onSubmit { rename(category) }
                    LabeledContent(AccountsCopy.color) {
                        ColorChoices(selection: Binding(get: { category.color }, set: { color in
                            model.updateCategory(XeniaCore.Category(id: category.id, name: category.name, color: color, symbol: category.symbol))
                        }))
                    }
                    SymbolChoices(symbols: AccountStyle.categorySymbols, tint: category.tint, selection: Binding(
                        get: { category.symbolName },
                        set: { symbol in
                            model.updateCategory(XeniaCore.Category(id: category.id, name: category.name, color: category.color, symbol: symbol))
                        }
                    ))
                }
                Section {
                    Button(AccountsCopy.deleteCategory, role: .destructive) { confirmingDelete = true }
                }
            }
            .formStyle(.grouped)
            .navigationTitle(category.name)
            .inlineTitle()
            .onAppear { name = category.name }
            .onDisappear { rename(category) }
            .confirmationDialog(OrganizeCopy.deleteTitle(category.name), isPresented: $confirmingDelete, titleVisibility: .visible) {
                Button(AccountsCopy.deleteCategory, role: .destructive) {
                    model.removeCategory(category.id)
                    dismiss()
                }
            } message: {
                Text(OrganizeCopy.deleteMessage)
            }
        }
    }

    private func rename(_ category: XeniaCore.Category) {
        let trimmed = name.trimmingCharacters(in: .whitespaces)
        guard !trimmed.isEmpty, trimmed != category.name else { return }
        model.updateCategory(XeniaCore.Category(id: category.id, name: trimmed, color: category.color, symbol: category.symbol))
    }
}

/// Organize, a page in Settings.
struct OrganizePage: View {
    var body: some View {
        Form { OrganizeSections() }
            .formStyle(.grouped)
            .navigationTitle("Organize")
            .inlineTitle()
            #if os(iOS)
            .toolbar { EditButton() }
            #endif
    }
}
