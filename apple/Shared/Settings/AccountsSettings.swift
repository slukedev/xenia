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
                // Its own photo, marked with its symbol as its conversations are.
                AvatarView(name: account.displayName ?? account.displayTitle, seed: account.seed, url: account.avatarUrl, size: 32, account: account.id)
                    .overlay(alignment: .bottomTrailing) {
                        AccountBadge(tint: account.tint, symbol: account.symbolName, side: 13)
                            .offset(x: 3, y: 3)
                    }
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
                    if account.isSignedIn, account.capabilities.displayName {
                        Section {
                            DisplayNameRow(account: account)
                        } header: {
                            Text(AccountsCopy.profile)
                        } footer: {
                            Text(AccountsCopy.profileFooter)
                        }
                    }
                    // Its description, color and symbol tell accounts apart; one account has nothing to tell apart.
                    if model.showsOrganize {
                        AccountLookSection(account: account)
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
                    if model.cloud.isActive {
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

/// How an account looks in Xenia, which only you see: its description, color, symbol and
/// category.
struct AccountLookSection: View {
    let account: AccountInfo

    @Environment(AppModel.self) private var model
    @State private var name = ""
    @FocusState private var naming: Bool

    var body: some View {
        let symbol = Binding(get: { account.symbolName }, set: { save(symbol: $0) })
        Section {
            LabeledContent(AccountsCopy.accountDescription) {
                TextField(AccountsCopy.accountDescription, text: $name, prompt: Text(account.displayName ?? account.address ?? ""))
                    .labelsHidden()
                    .multilineTextAlignment(.trailing)
                    .focused($naming)
                    .onSubmit(saveName)
                    .submitLabel(.done)
            }
            LabeledContent(AccountsCopy.color) {
                ColorChoices(selection: Binding(get: { account.color }, set: { save(color: $0) }))
            }
            #if os(macOS)
            LabeledContent(AccountsCopy.symbol) {
                SymbolMenu(symbols: AccountStyle.accountSymbols, tint: account.tint, selection: symbol)
            }
            #else
            SymbolChoices(symbols: AccountStyle.accountSymbols, tint: account.tint, selection: symbol)
            #endif
            CategoryPicker(account: account)
        } header: {
            Text(AccountsCopy.inXenia)
        } footer: {
            Text(AccountsCopy.inXeniaFooter)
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

    /// The Mac's swatches are the size of System Settings' accent colors.
    #if os(macOS)
    private static let side: CGFloat = 16
    private static let spacing: CGFloat = Theme.Spacing.xs
    #else
    private static let side: CGFloat = 22
    private static let spacing: CGFloat = Theme.Spacing.xs + 2
    #endif

    var body: some View {
        HStack(spacing: Self.spacing) {
            ForEach(0..<Theme.personColors.count, id: \.self) { index in
                let value = UInt32(index)
                Button {
                    picks += 1
                    selection = value
                } label: {
                    Circle()
                        .fill(Theme.personColors[index].gradient)
                        .frame(width: Self.side, height: Self.side)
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

#if os(macOS)
/// The chosen symbol on its color, as a pop-up: every symbol waits in a grid in a popover, so
/// the row stays one control wide.
struct SymbolMenu: View {
    let symbols: [String]
    let tint: Color
    @Binding var selection: String
    @State private var choosing = false

    private static let cell: CGFloat = 30

    var body: some View {
        Button {
            choosing.toggle()
        } label: {
            HStack(spacing: Theme.Spacing.xs) {
                Image(systemName: selection)
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(.white)
                    .frame(width: 16, height: 16)
                    .background(tint.gradient, in: .circle)
                    .contentTransition(.symbolEffect(.replace))
                Image(systemName: "chevron.up.chevron.down")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(.secondary)
            }
        }
        .accessibilityLabel(Text(AccountsCopy.symbol))
        .popover(isPresented: $choosing, arrowEdge: .bottom) {
            LazyVGrid(
                columns: Array(repeating: GridItem(.fixed(Self.cell), spacing: Theme.Spacing.xs), count: symbols.count > 12 ? 8 : 6),
                spacing: Theme.Spacing.xs
            ) {
                ForEach(symbols, id: \.self) { symbol in
                    let isSelected = selection == symbol
                    Button {
                        selection = symbol
                        choosing = false
                    } label: {
                        Image(systemName: symbol)
                            .font(.system(size: 13, weight: .semibold))
                            .foregroundStyle(isSelected ? AnyShapeStyle(.white) : AnyShapeStyle(tint))
                            .frame(width: Self.cell, height: Self.cell)
                            .background(isSelected ? AnyShapeStyle(tint.gradient) : AnyShapeStyle(.fill.tertiary), in: .circle)
                            .contentShape(.circle)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(Text(AccountsCopy.symbol))
                    .accessibilityAddTraits(isSelected ? .isSelected : [])
                }
            }
            .padding(Theme.Spacing.m)
        }
    }
}
#endif

/// The category an account is in, or none, with New Category… at the end.
struct CategoryPicker: View {
    let account: AccountInfo
    /// The row's name: the account's when listing several, otherwise "Category".
    var title: String?

    @Environment(AppModel.self) private var model
    @State private var naming = false
    @State private var newName = ""

    var body: some View {
        picker.alert(OrganizeCopy.newCategoryTitle, isPresented: $naming) {
            TextField(OrganizeCopy.categoryName, text: $newName)
            Button(OrganizeCopy.cancel, role: .cancel) { newName = "" }
            Button(AccountsCopy.addCategory) { add() }
        }
    }

    private var current: String {
        model.category(account.categoryId)?.name ?? AccountsCopy.noCategory
    }

    @ViewBuilder
    private var choices: some View {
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
    }

    /// A pop-up button on the Mac, as a form's other choices are; on iPhone the row itself opens
    /// the menu.
    @ViewBuilder
    private var picker: some View {
        #if os(macOS)
        // A pop-up button, with New Category… at its foot as Calendar puts Custom….
        Picker(title ?? AccountsCopy.category, selection: Binding<CategoryChoice>(
            get: { .category(account.categoryId) },
            set: { choice in
                switch choice {
                case .category(let id): model.setCategory(id, for: account.id)
                case .new: naming = true
                }
            }
        )) {
            Text(AccountsCopy.noCategory).tag(CategoryChoice.category(nil))
            ForEach(model.organize.categories) { category in
                Label(category.name, systemImage: category.symbolName).tag(CategoryChoice.category(category.id))
            }
            Divider()
            Text(AccountsCopy.newCategory).tag(CategoryChoice.new)
        }
        .pickerStyle(.menu)
        #else
        Menu {
            choices
        } label: {
            LabeledContent(title ?? AccountsCopy.category) {
                HStack(spacing: Theme.Spacing.xs) {
                    Text(current)
                    Image(systemName: "chevron.up.chevron.down")
                        .font(.caption2.weight(.semibold))
                }
                .foregroundStyle(.secondary)
            }
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        #endif
    }

    private enum CategoryChoice: Hashable {
        case category(String?)
        case new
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
            Button(OrganizeCopy.editEllipsis) { editing = category }
        }
        .sheet(item: $editing) { category in
            MacSheet(width: 420, followsForm: true) {
                MacSheetHeader(model.category(category.id)?.name ?? category.name)
                CategoryEditor(categoryID: category.id)
                    .macSheetForm()
            } actions: {
                Button(OrganizeCopy.done) { editing = nil }
                    .sheetPrimaryAction()
            }
            .onExitCommand { editing = nil }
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

/// Together or By Account, each a small picture of the layout it makes. Chosen, a ring follows
/// the picture's corners an even gap outside it, as System Settings marks its Appearance.
private struct ModeCard: View {
    let mode: OrganizeMode
    let isSelected: Bool
    let action: () -> Void

    private static let gap: CGFloat = 3
    private static let ring: CGFloat = 2.5

    var body: some View {
        Button(action: action) {
            VStack(spacing: Theme.Spacing.s) {
                ModePreview(mode: mode)
                    .padding(Self.gap + Self.ring)
                    .overlay {
                        RoundedRectangle(cornerRadius: ModePreview.cornerRadius + Self.gap + Self.ring, style: .continuous)
                            .strokeBorder(.tint, lineWidth: Self.ring)
                            .opacity(isSelected ? 1 : 0)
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
            .animation(Theme.Motion.flip, value: isSelected)
        }
        .buttonStyle(.plain)
        // Labeled on the button itself, so VoiceOver and Accessibility Keyboard press it.
        .accessibilityLabel(Text(AccountsCopy.modeName(mode)))
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        #if os(iOS)
        .sensoryFeedback(.selection, trigger: isSelected)
        #endif
    }
}

/// The layout in miniature. On iPhone, a phone: one list wearing account badges, or a page under
/// the floating account tabs. On the Mac, a window: the sidebar beside the list, or the list
/// alone with the account tabs at its foot.
private struct ModePreview: View {
    let mode: OrganizeMode

    #if os(macOS)
    static let cornerRadius: CGFloat = 9
    private static let size = CGSize(width: 124, height: 80)
    #else
    static let cornerRadius: CGFloat = 14
    private static let size = CGSize(width: 78, height: 120)
    #endif

    private static let badgeColors: [Color] = [.indigo, .teal, .green, .indigo, .teal]

    var body: some View {
        content
            .frame(width: Self.size.width, height: Self.size.height, alignment: .topLeading)
            .background(.background)
            .clipShape(.rect(cornerRadius: Self.cornerRadius, style: .continuous))
            .overlay {
                RoundedRectangle(cornerRadius: Self.cornerRadius, style: .continuous)
                    .strokeBorder(.separator, lineWidth: 1)
            }
            .accessibilityHidden(true)
    }

    @ViewBuilder
    private var content: some View {
        #if os(macOS)
        HStack(spacing: 0) {
            if mode == .together {
                sidebar
                    .frame(width: 30)
                    .frame(maxHeight: .infinity, alignment: .top)
                    .background(.fill.tertiary)
            }
            VStack(alignment: .leading, spacing: 0) {
                if mode == .byAccount { trafficLights.padding(.bottom, 8) } else { Color.clear.frame(height: 11) }
                rows(4, avatar: 7, spacing: 6, badges: mode == .together)
                Spacer(minLength: 0)
                if mode == .byAccount {
                    tabs(width: 36, height: 7)
                        .frame(maxWidth: .infinity)
                }
            }
            .padding(.horizontal, 5)
            .padding(.vertical, 5)
            .frame(width: mode == .together ? 46 : 52)
            .frame(maxHeight: .infinity)
            Rectangle().fill(.separator).frame(width: 0.5)
            conversation
        }
        #else
        VStack(alignment: .leading, spacing: 7) {
            Capsule().fill(.primary.opacity(0.7)).frame(width: 30, height: 4)
            rows(mode == .together ? 5 : 4, avatar: 11, spacing: 7, badges: mode == .together)
            Spacer(minLength: 0)
            if mode == .byAccount {
                HStack(spacing: 3) {
                    tabs(width: 44, height: 11)
                    Circle().fill(.fill.secondary).frame(width: 11, height: 11)
                }
                .frame(maxWidth: .infinity)
            }
        }
        .padding(8)
        #endif
    }

    private func rows(_ count: Int, avatar: CGFloat, spacing: CGFloat, badges: Bool) -> some View {
        VStack(alignment: .leading, spacing: spacing) {
            ForEach(0..<count, id: \.self) { index in
                HStack(spacing: avatar * 0.45) {
                    Circle()
                        .fill(.fill.secondary)
                        .frame(width: avatar, height: avatar)
                        .overlay(alignment: .bottomTrailing) {
                            if badges {
                                Circle().fill(Self.badgeColors[index]).frame(width: avatar * 0.45, height: avatar * 0.45)
                            }
                        }
                    VStack(alignment: .leading, spacing: 2) {
                        Capsule().fill(.fill.secondary).frame(width: avatar * 2.6, height: max(2, avatar * 0.27))
                        Capsule().fill(.fill.tertiary).frame(width: avatar * 3.4, height: max(2, avatar * 0.27))
                    }
                }
            }
        }
    }

    /// The floating account tabs, the first chosen.
    private func tabs(width: CGFloat, height: CGFloat) -> some View {
        HStack(spacing: 0) {
            ForEach(0..<3, id: \.self) { index in
                Circle()
                    .fill(Self.badgeColors[index])
                    .frame(width: height * 0.4, height: height * 0.4)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background {
                        if index == 0 { Capsule().fill(.fill.secondary) }
                    }
            }
        }
        .padding(1.5)
        .frame(width: width, height: height)
        .background(.fill.quaternary, in: .capsule)
        .overlay { Capsule().strokeBorder(.separator, lineWidth: 0.5) }
    }

    #if os(macOS)
    private var trafficLights: some View {
        HStack(spacing: 2.5) {
            ForEach([Color.red, .yellow, .green], id: \.self) { color in
                Circle().fill(color.opacity(0.8)).frame(width: 4, height: 4)
            }
        }
    }

    /// All Messages, then an account per row in its color.
    private var sidebar: some View {
        VStack(alignment: .leading, spacing: 6) {
            trafficLights.padding(.bottom, 2)
            ForEach(0..<4, id: \.self) { index in
                HStack(spacing: 3) {
                    RoundedRectangle(cornerRadius: 1.5)
                        .fill(index == 0 ? AnyShapeStyle(.tint) : AnyShapeStyle(Self.badgeColors[index]))
                        .frame(width: 5, height: 5)
                    Capsule().fill(.fill.secondary).frame(width: 14, height: 2.5)
                }
                .padding(.horizontal, 2)
                .padding(.vertical, 1.5)
                .background {
                    if index == 0 { RoundedRectangle(cornerRadius: 2).fill(.fill.secondary) }
                }
            }
        }
        .padding(5)
    }

    /// The open conversation: a few bubbles, the last one sent.
    private var conversation: some View {
        VStack(spacing: 5) {
            Spacer(minLength: 0)
            Capsule().fill(.fill.secondary).frame(width: 26, height: 6)
                .frame(maxWidth: .infinity, alignment: .leading)
            Capsule().fill(.fill.secondary).frame(width: 18, height: 6)
                .frame(maxWidth: .infinity, alignment: .leading)
            Capsule().fill(.tint).frame(width: 24, height: 6)
                .frame(maxWidth: .infinity, alignment: .trailing)
            Capsule().fill(.fill.tertiary).frame(height: 7)
                .padding(.top, 2)
        }
        .padding(6)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
    #endif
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
                    let symbol = Binding(
                        get: { category.symbolName },
                        set: { symbol in
                            model.updateCategory(XeniaCore.Category(id: category.id, name: category.name, color: category.color, symbol: symbol))
                        }
                    )
                    #if os(macOS)
                    LabeledContent(AccountsCopy.symbol) {
                        SymbolMenu(symbols: AccountStyle.categorySymbols, tint: category.tint, selection: symbol)
                    }
                    #else
                    SymbolChoices(symbols: AccountStyle.categorySymbols, tint: category.tint, selection: symbol)
                    #endif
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
