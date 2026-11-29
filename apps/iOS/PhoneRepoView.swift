import NeutrinoKit
import SwiftUI

/// Full repository hub: Code browser, Commit history, Pull Requests, and CI Runs.
struct PhoneRepoView: View {
    enum SectionTab: String, CaseIterable, Identifiable {
        case code = "Code"
        case commits = "Commits"
        case pulls = "Pulls"
        case runs = "Runs"
        var id: String { rawValue }
    }

    @Environment(PhoneModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    var repoID: String

    @State private var tab: SectionTab = .code
    @State private var branches: [Branch] = []
    @State private var selectedRev: String?
    @State private var confirmDelete = false
    @State private var showBranches = false
    @State private var showRules = false
    @State private var showVault = false

    private var repo: Repo? {
        model.repos.first(where: { $0.id == repoID })
    }

    private var repoTitle: String {
        repo?.name ?? repoID
    }

    private var activeRevLabel: String {
        selectedRev ?? repo?.head?.label ?? "HEAD"
    }

    var body: some View {
        VStack(spacing: 0) {
            Picker("Section", selection: $tab) {
                ForEach(SectionTab.allCases) { t in
                    Text(t.rawValue).tag(t)
                }
            }
            .pickerStyle(.segmented)
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
            .background(N.ground)

            Group {
                switch tab {
                case .code:
                    PhoneRepoCodeSection(repoID: repoID, branches: branches, selectedRev: $selectedRev, activeRevLabel: activeRevLabel)
                case .commits:
                    PhoneRepoCommitsSection(repoID: repoID, branches: branches, selectedRev: $selectedRev, activeRevLabel: activeRevLabel)
                case .pulls:
                    PhoneRepoPullsSection(repoID: repoID, branches: branches, defaultBranch: repo?.head?.label ?? "main")
                case .runs:
                    PhoneRepoRunsSection(repoID: repoID, branches: branches, defaultBranch: repo?.head?.label ?? "main")
                }
            }
        }
        .navigationTitle(repoTitle)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    Button {
                        model.togglePin(repoID)
                    } label: {
                        Label(model.isPinned(repoID) ? "Unpin Repository" : "Pin Repository",
                              systemImage: model.isPinned(repoID) ? "pin.slash" : "pin")
                    }
                    Divider()
                    Button {
                        showBranches = true
                    } label: {
                        Label("Branches & Tags", systemImage: "arrow.triangle.branch")
                    }
                    Button {
                        showRules = true
                    } label: {
                        Label("Branch Rules", systemImage: "lock.shield")
                    }
                    Button {
                        showVault = true
                    } label: {
                        Label("Secrets & Vault", systemImage: "key.fill")
                    }
                    Divider()
                    Button(role: .destructive) {
                        confirmDelete = true
                    } label: {
                        Label("Delete Repository", systemImage: "trash")
                    }
                } label: {
                    Image(systemName: "ellipsis.circle")
                }
                .accessibilityLabel("Repository actions")
            }
        }
        .task(id: repoID) {
            guard let service = model.service else { return }
            branches = (try? await service.branches(repo: repoID)) ?? []
        }
        .navigationDestination(isPresented: $showBranches) {
            PhoneBranchesView(repo: repoID)
        }
        .navigationDestination(isPresented: $showRules) {
            PhoneBranchRulesView(repo: repoID)
        }
        .navigationDestination(isPresented: $showVault) {
            PhoneVaultView(repo: repoID)
        }
        .confirmationDialog("Delete \(repoTitle) on \(model.link?.name ?? "server")?", isPresented: $confirmDelete, titleVisibility: .visible) {
            Button("Delete Hosted Repository", role: .destructive) {
                Task {
                    if await model.deleteHosted(repo: repoID) {
                        dismiss()
                    }
                }
            }
        } message: {
            Text("The server moves hosted repositories to its deleted folder.")
        }
    }
}

// MARK: - Code section

private struct PhoneRepoCodeSection: View {
    @Environment(PhoneModel.self) private var model
    var repoID: String
    var branches: [Branch]
    @Binding var selectedRev: String?
    var activeRevLabel: String

    @State private var overview: RepoOverview?
    @State private var tree: TreeListing?
    @State private var commits: [String: EntryCommit] = [:]
    @State private var readme: BlobContent?
    @State private var error: String?
    @State private var loading = false

    private var localBranches: [Branch] { branches.filter { $0.kind == .local } }
    private var tags: [Branch] { branches.filter { $0.kind == .tag } }

    var body: some View {
        List {
            Section {
                branchBar
                if let overview {
                    VStack(alignment: .leading, spacing: 12) {
                        LazyVGrid(columns: [GridItem(.flexible()), GridItem(.flexible())], spacing: 8) {
                            PhoneMetricTile(label: "Commits", value: "\(overview.commits.formatted())\(overview.commitsCapped ? "+" : "")", color: N.text, subtitle: activeRevLabel)
                            PhoneMetricTile(label: "Files", value: "\(overview.files.formatted())", color: N.indigo, subtitle: overview.languages.first?.name)
                            PhoneMetricTile(label: "Branches", value: "\(localBranches.count)", color: N.sky, subtitle: "\(tags.count) tags")
                            PhoneMetricTile(label: "Contributors", value: "\(overview.contributors)", color: N.mint, subtitle: overview.license)
                        }
                        if !overview.languages.isEmpty {
                            PhoneLanguageBar(languages: overview.languages)
                        }
                    }
                    .padding(.vertical, 4)
                }
            }

            if let error {
                Section {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .font(.footnote)
                        .foregroundStyle(N.danger)
                }
            }

            if let tree {
                let sorted = sortedEntries(tree.entries)
                Section("Files") {
                    if loading && sorted.isEmpty {
                        ProgressView()
                    } else if sorted.isEmpty {
                        Text("Empty repository at \(activeRevLabel).")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(sorted) { entry in
                            TreeEntryRow(repo: repoID, rev: selectedRev, entry: entry, lastCommit: commits[entry.name])
                        }
                    }
                }
            } else if loading {
                Section {
                    ProgressView()
                }
            }

            if let readme, let text = readme.text, !text.isEmpty {
                Section(readme.path) {
                    PhoneMarkdownView(text: text)
                        .padding(.vertical, 4)
                }
            }
        }
        .refreshable { await load() }
        .task(id: "\(repoID):\(selectedRev ?? "")") {
            await load()
        }
    }

    private var branchBar: some View {
        HStack {
            Menu {
                if !localBranches.isEmpty {
                    SwiftUI.Section("Branches") {
                        ForEach(localBranches) { b in
                            Button {
                                selectedRev = b.isHead ? nil : b.name
                            } label: {
                                HStack {
                                    Text(b.isHead ? "\(b.name) (default)" : b.name)
                                    if (selectedRev == nil && b.isHead) || selectedRev == b.name {
                                        Image(systemName: "checkmark")
                                    }
                                }
                            }
                        }
                    }
                }
                if !tags.isEmpty {
                    SwiftUI.Section("Tags") {
                        ForEach(tags.prefix(30)) { t in
                            Button(t.name) { selectedRev = t.name }
                        }
                    }
                }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: "arrow.triangle.branch")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(N.indigo)
                    Text(activeRevLabel)
                        .font(N.mono(13, weight: .semibold))
                        .foregroundStyle(N.text)
                    Image(systemName: "chevron.up.chevron.down")
                        .font(.caption2)
                        .foregroundStyle(N.faint)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .background(N.surfacePill, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            }

            Spacer()

            if let sha = tree?.commit {
                NavigationLink(value: CommitRef(repo: repoID, sha: sha)) {
                    Text(String(sha.prefix(7)))
                        .font(N.mono(12))
                        .foregroundStyle(N.sky)
                }
            }
        }
    }

    private func load() async {
        guard let service = model.service else { return }
        loading = true
        defer { loading = false }
        error = nil
        do {
            async let overviewTask = service.overview(repo: repoID, rev: selectedRev)
            async let treeTask = service.tree(repo: repoID, rev: selectedRev, path: "")
            async let entryCommitsTask = service.treeCommits(repo: repoID, rev: selectedRev, path: "")

            let o = try? await overviewTask
            let t = try await treeTask
            let ec = (try? await entryCommitsTask) ?? []

            overview = o
            tree = t
            commits = Dictionary(uniqueKeysWithValues: ec.map { ($0.name, $0) })

            if let readmePath = o?.readme {
                readme = try? await service.blob(repo: repoID, rev: selectedRev, path: readmePath)
            } else {
                readme = nil
            }
        } catch {
            self.error = error.localizedDescription
        }
    }
}

// MARK: - Commits section

private struct PhoneRepoCommitsSection: View {
    @Environment(PhoneModel.self) private var model
    var repoID: String
    var branches: [Branch]
    @Binding var selectedRev: String?
    var activeRevLabel: String

    @State private var entries: [LogEntry] = []
    @State private var hasMore = false
    @State private var query = ""
    @State private var loading = false
    @State private var error: String?

    var body: some View {
        List {
            Section {
                HStack(spacing: 8) {
                    Image(systemName: "magnifyingglass")
                        .foregroundStyle(N.faint)
                    TextField("Search commits on \(activeRevLabel)", text: $query)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .submitLabel(.search)
                        .onSubmit { Task { await load(reset: true) } }
                    if !query.isEmpty {
                        Button {
                            query = ""
                            Task { await load(reset: true) }
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .foregroundStyle(N.faint)
                        }
                        .buttonStyle(.plain)
                    }
                }
            }

            if let error {
                Section {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .font(.footnote)
                        .foregroundStyle(N.danger)
                }
            }

            Section("Commits · \(activeRevLabel)") {
                if loading && entries.isEmpty {
                    ProgressView()
                } else if entries.isEmpty {
                    Text("No commits matched.")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(entries) { c in
                        NavigationLink(value: CommitRef(repo: repoID, sha: c.sha)) {
                            VStack(alignment: .leading, spacing: 4) {
                                Text(c.subject)
                                    .font(.subheadline.weight(.medium))
                                    .foregroundStyle(N.text)
                                    .lineLimit(2)
                                if !c.refs.isEmpty {
                                    ScrollView(.horizontal, showsIndicators: false) {
                                        HStack(spacing: 4) {
                                            ForEach(c.refs, id: \.name) { r in
                                                PhoneBadge(
                                                    text: r.name,
                                                    color: r.kind == .head ? N.indigo : (r.kind == .tag ? N.amber : N.sky),
                                                    monospaced: true
                                                )
                                            }
                                        }
                                    }
                                }
                                HStack(spacing: 6) {
                                    Text(c.shortSHA)
                                        .font(N.mono(11))
                                        .foregroundStyle(N.sky)
                                    Text("·")
                                        .foregroundStyle(N.faint)
                                    Text(c.author.name)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                    Spacer()
                                    Text(Format.ago(c.time))
                                        .font(.caption2)
                                        .foregroundStyle(.tertiary)
                                }
                            }
                            .padding(.vertical, 2)
                        }
                    }

                    if hasMore {
                        Button {
                            Task { await load(reset: false) }
                        } label: {
                            HStack {
                                Spacer()
                                if loading { ProgressView() } else { Text("Load more commits") }
                                Spacer()
                            }
                        }
                        .disabled(loading)
                    }
                }
            }
        }
        .refreshable { await load(reset: true) }
        .task(id: "\(repoID):\(selectedRev ?? "")") {
            await load(reset: true)
        }
    }

    private func load(reset: Bool) async {
        guard let service = model.service else { return }
        loading = true
        defer { loading = false }
        error = nil
        let skip = reset ? 0 : UInt32(entries.count)
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            let page = try await service.log(LogQuery(
                repo: repoID,
                rev: selectedRev,
                all: false,
                skip: skip,
                limit: 30,
                query: q.isEmpty ? nil : q
            ))
            if reset {
                entries = page.commits
            } else {
                entries.append(contentsOf: page.commits)
            }
            hasMore = page.hasMore
        } catch {
            self.error = error.localizedDescription
        }
    }
}

// MARK: - Pulls section

private struct PhoneRepoPullsSection: View {
    enum Filter: String, CaseIterable, Identifiable {
        case open = "Open"
        case closed = "Closed"
        var id: String { rawValue }
    }

    @Environment(PhoneModel.self) private var model
    var repoID: String
    var branches: [Branch]
    var defaultBranch: String

    @State private var pulls: [PullRequest] = []
    @State private var filter: Filter = .open
    @State private var error: String?
    @State private var loading = false
    @State private var creating = false

    private var visible: [PullRequest] {
        pulls.filter { filter == .open ? $0.state == .open : $0.state != .open }
    }

    var body: some View {
        List {
            Section {
                HStack {
                    Picker("State", selection: $filter) {
                        ForEach(Filter.allCases) { f in
                            Text(f.rawValue).tag(f)
                        }
                    }
                    .pickerStyle(.segmented)

                    Button {
                        creating = true
                    } label: {
                        Label("New", systemImage: "plus")
                            .font(.subheadline.weight(.medium))
                    }
                    .buttonStyle(.borderedProminent)
                }
            }

            if let error {
                Section {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .font(.footnote)
                        .foregroundStyle(N.danger)
                }
            }

            Section {
                if loading && pulls.isEmpty {
                    ProgressView()
                } else if visible.isEmpty {
                    ContentUnavailableView(
                        filter == .open ? "No open pull requests" : "No closed pull requests",
                        systemImage: "arrow.triangle.pull"
                    )
                } else {
                    ForEach(visible) { p in
                        NavigationLink(value: PullRef(repo: p.repo, number: p.number)) {
                            VStack(alignment: .leading, spacing: 4) {
                                HStack(spacing: 6) {
                                    Text("#\(p.number)")
                                        .font(N.mono(11, weight: .semibold))
                                        .foregroundStyle(.secondary)
                                    Text(p.title)
                                        .font(.subheadline.weight(.medium))
                                        .lineLimit(2)
                                    Spacer()
                                    if p.state != .open {
                                        PhoneStateChip(state: p.state)
                                    }
                                }
                                HStack {
                                    PhoneBranchFlow(source: p.source, target: p.target)
                                    Spacer()
                                    if p.openNotes > 0 {
                                        Label("\(p.openNotes)", systemImage: "text.bubble")
                                            .font(.caption)
                                            .foregroundStyle(N.warn)
                                    }
                                    Text(Format.ago(p.updatedAt))
                                        .font(.caption2)
                                        .foregroundStyle(.tertiary)
                                }
                            }
                            .padding(.vertical, 2)
                        }
                    }
                }
            }
        }
        .refreshable { await load() }
        .task(id: repoID) { await load() }
        .sheet(isPresented: $creating, onDismiss: { Task { await load() } }) {
            CreatePullSheet(repoID: repoID, branches: branches, defaultBranch: defaultBranch)
        }
    }

    private func load() async {
        guard let service = model.service else { return }
        loading = true
        defer { loading = false }
        error = nil
        do {
            pulls = try await service.pulls(repo: repoID)
        } catch {
            self.error = error.localizedDescription
        }
    }
}

private struct CreatePullSheet: View {
    @Environment(PhoneModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    var repoID: String
    var branches: [Branch]
    var defaultBranch: String

    @State private var source = ""
    @State private var target = ""
    @State private var title = ""
    @State private var bodyText = ""

    private var localNames: [String] {
        branches.filter { $0.kind == .local }.map(\.name)
    }

    var body: some View {
        NavigationStack {
            Form {
                Section("Branches") {
                    if localNames.isEmpty {
                        TextField("Source branch", text: $source)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                        TextField("Target branch", text: $target)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                    } else {
                        Picker("Source", selection: $source) {
                            ForEach(localNames, id: \.self) { Text($0).tag($0) }
                        }
                        Picker("Target", selection: $target) {
                            ForEach(localNames, id: \.self) { Text($0).tag($0) }
                        }
                    }
                }
                Section("Details") {
                    TextField("Title", text: $title)
                    TextField("Description (optional)", text: $bodyText, axis: .vertical)
                        .lineLimit(3...8)
                }
                Section {
                    Button {
                        Task {
                            if let d = await model.createPull(
                                repo: repoID,
                                title: title.trimmingCharacters(in: .whitespacesAndNewlines),
                                body: bodyText.trimmingCharacters(in: .whitespacesAndNewlines),
                                source: source,
                                target: target
                            ) {
                                dismiss()
                                model.openPull = PullRef(repo: d.pull.repo, number: d.pull.number)
                            }
                        }
                    } label: {
                        Text(model.busy == "Opening PR" ? "Opening…" : "Open Pull Request")
                            .frame(maxWidth: .infinity)
                    }
                    .disabled(
                        title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ||
                        source.isEmpty || target.isEmpty || source == target || model.busy != nil
                    )
                }
            }
            .navigationTitle("New Pull Request")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
            .onAppear {
                if target.isEmpty { target = defaultBranch }
                if source.isEmpty {
                    source = localNames.first(where: { $0 != target }) ?? target
                }
            }
        }
    }
}

// MARK: - Runs section

private struct PhoneRepoRunsSection: View {
    @Environment(PhoneModel.self) private var model
    var repoID: String
    var branches: [Branch]
    var defaultBranch: String

    @State private var runs: [Run] = []
    @State private var error: String?
    @State private var loading = false
    @State private var dispatching = false

    var body: some View {
        List {
            Section {
                Button {
                    dispatching = true
                } label: {
                    Label("Run Workflow…", systemImage: "play.circle.fill")
                        .foregroundStyle(N.amber)
                }
            }

            if let error {
                Section {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .font(.footnote)
                        .foregroundStyle(N.danger)
                }
            }

            Section("CI Runs") {
                if loading && runs.isEmpty {
                    ProgressView()
                } else if runs.isEmpty {
                    ContentUnavailableView("No runs yet", systemImage: "play.circle")
                } else {
                    ForEach(runs) { r in
                        NavigationLink(value: RunRef(repo: r.repo, id: r.id)) {
                            PhoneRunRow(run: r)
                        }
                    }
                }
            }
        }
        .refreshable { await load() }
        .task(id: repoID) { await load() }
        .sheet(isPresented: $dispatching, onDismiss: { Task { await load() } }) {
            DispatchWorkflowSheet(repoID: repoID, branches: branches, defaultBranch: defaultBranch)
        }
    }

    private func load() async {
        guard let service = model.service else { return }
        loading = true
        defer { loading = false }
        error = nil
        do {
            runs = try await service.runs(repo: repoID, pull: nil)
        } catch {
            self.error = error.localizedDescription
        }
    }
}

private struct DispatchWorkflowSheet: View {
    @Environment(PhoneModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    var repoID: String
    var branches: [Branch]
    var defaultBranch: String

    @State private var branch = ""
    @State private var workflows: [WorkflowFile] = []
    @State private var selectedWorkflow = ""
    @State private var error: String?

    private var localBranches: [String] {
        let list = branches.filter { $0.kind == .local }.map(\.name)
        return list.isEmpty ? [defaultBranch] : list
    }

    var body: some View {
        NavigationStack {
            Form {
                Section("Target") {
                    Picker("Branch", selection: $branch) {
                        ForEach(localBranches, id: \.self) { Text($0).tag($0) }
                    }
                    if workflows.isEmpty {
                        Text("No workflow files found on \(branch).")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                    } else {
                        Picker("Workflow", selection: $selectedWorkflow) {
                            ForEach(workflows) { wf in
                                Text(wf.name ?? wf.file).tag(wf.file)
                            }
                        }
                    }
                }
                if let error {
                    Section {
                        Text(error).font(.footnote).foregroundStyle(N.danger)
                    }
                }
                Section {
                    Button {
                        Task {
                            if let _ = await model.dispatch(repo: repoID, workflow: selectedWorkflow, branch: branch) {
                                dismiss()
                            }
                        }
                    } label: {
                        Text(model.busy == "Starting run" ? "Starting…" : "Start Workflow Run")
                            .frame(maxWidth: .infinity)
                    }
                    .disabled(selectedWorkflow.isEmpty || branch.isEmpty || model.busy != nil)
                }
            }
            .navigationTitle("Run Workflow")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
            .onAppear {
                if branch.isEmpty { branch = defaultBranch }
            }
            .task(id: branch) {
                guard let service = model.service, !branch.isEmpty else { return }
                do {
                    workflows = try await service.workflows(repo: repoID, branch: branch)
                    if !workflows.contains(where: { $0.file == selectedWorkflow }) {
                        selectedWorkflow = workflows.first?.file ?? ""
                    }
                    error = nil
                } catch {
                    self.error = error.localizedDescription
                }
            }
        }
    }
}
