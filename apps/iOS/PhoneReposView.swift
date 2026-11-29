import NeutrinoKit
import SwiftUI

/// Tab 2: All hosted repositories on the paired server, with pinning and creation.
struct PhoneReposView: View {
    @Environment(PhoneModel.self) private var model
    @State private var search = ""
    @State private var creating = false

    private var filtered: [Repo] {
        let sorted = model.repos.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        let q = search.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty else { return sorted }
        return sorted.filter {
            $0.name.localizedCaseInsensitiveContains(q) || ($0.head?.label.localizedCaseInsensitiveContains(q) ?? false)
        }
    }

    private var pinned: [Repo] {
        guard search.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return [] }
        return filtered.filter { model.isPinned($0.id) }
    }

    private var unpinned: [Repo] {
        guard search.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return filtered }
        return filtered.filter { !model.isPinned($0.id) }
    }

    var body: some View {
        @Bindable var model = model
        NavigationStack {
            List {
                if case let .offline(why) = model.status {
                    Section {
                        Label(why, systemImage: "wifi.exclamationmark")
                            .font(.footnote)
                            .foregroundStyle(N.warn)
                    }
                }

                if !pinned.isEmpty {
                    Section("Pinned") {
                        ForEach(pinned) { repo in
                            repoLink(repo, isPinned: true)
                        }
                    }
                }

                if !unpinned.isEmpty {
                    Section(pinned.isEmpty ? "Hosted Repositories" : "All Repositories") {
                        ForEach(unpinned) { repo in
                            repoLink(repo, isPinned: false)
                        }
                    }
                } else if pinned.isEmpty {
                    ContentUnavailableView(
                        search.isEmpty ? "No repositories yet" : "No matches",
                        systemImage: "folder",
                        description: Text(search.isEmpty
                            ? "Tap + to create a hosted repository on \(model.link?.name ?? "your server")."
                            : "No hosted repositories match \"\(search)\".")
                    )
                }
            }
            .navigationTitle("Repos")
            .searchable(text: $search, prompt: "Filter repositories")
            .refreshable { await model.refresh() }
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        creating = true
                    } label: {
                        Image(systemName: "plus")
                    }
                    .accessibilityLabel("Create repository")
                }
            }
            .sheet(isPresented: $creating) {
                CreateHostedRepoSheet()
            }
            .navigationDestination(for: Repo.self) { repo in
                PhoneRepoView(repoID: repo.id)
            }
            .navigationDestination(item: $model.openRepo) { id in
                PhoneRepoView(repoID: id)
            }
            .navigationDestination(for: PullRef.self) { PhonePullView(ref: $0) }
            .navigationDestination(for: RunRef.self) { PhoneRunView(ref: $0) }
            .navigationDestination(for: CommitRef.self) { PhoneCommitView(repo: $0.repo, sha: $0.sha) }
            .navigationDestination(for: DirRef.self) { PhoneDirectoryView(repo: $0.repo, rev: $0.rev, path: $0.path) }
            .navigationDestination(for: FileRef.self) { PhoneBlobView(repo: $0.repo, rev: $0.rev, path: $0.path) }
        }
    }

    private func repoLink(_ repo: Repo, isPinned: Bool) -> some View {
        NavigationLink(value: repo) {
            VStack(alignment: .leading, spacing: 5) {
                HStack(spacing: 8) {
                    Image(systemName: repo.error != nil ? "exclamationmark.triangle.fill" : "shippingbox.fill")
                        .font(.subheadline)
                        .foregroundStyle(repo.error != nil ? N.danger : N.indigo)
                    Text(repo.name)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(N.text)
                        .lineLimit(1)
                    Spacer()
                    if let head = repo.head {
                        PhoneBadge(text: head.label, color: N.sky, monospaced: true)
                    }
                }
                if let err = repo.error {
                    Text(err)
                        .font(.caption)
                        .foregroundStyle(N.danger)
                        .lineLimit(2)
                } else {
                    HStack(spacing: 8) {
                        if let sha = repo.head?.sha {
                            Text(String(sha.prefix(7)))
                                .font(N.mono(11))
                                .foregroundStyle(N.muted)
                        }
                        Spacer()
                        let openPRs = model.inbox.open.filter { $0.repo == repo.id }.count +
                            model.inbox.ready.filter { $0.repo == repo.id }.count
                        if openPRs > 0 {
                            Label("\(openPRs)", systemImage: "arrow.triangle.pull")
                                .font(.caption2.monospaced())
                                .foregroundStyle(N.mint)
                        }
                    }
                }
            }
            .padding(.vertical, 3)
        }
        .swipeActions(edge: .leading, allowsFullSwipe: true) {
            Button {
                model.togglePin(repo.id)
            } label: {
                Label(isPinned ? "Unpin" : "Pin", systemImage: isPinned ? "pin.slash" : "pin.fill")
            }
            .tint(N.indigo)
        }
    }
}

private struct CreateHostedRepoSheet: View {
    @Environment(PhoneModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var description = ""

    private var cleanName: String {
        name.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    var body: some View {
        NavigationStack {
            Form {
                Section("Repository") {
                    TextField("Name (e.g. atlas)", text: $name)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                    TextField("Description (optional)", text: $description)
                }
                Section {
                    Button {
                        Task {
                            let desc = description.trimmingCharacters(in: .whitespacesAndNewlines)
                            if let created = await model.createHosted(name: cleanName, description: desc.isEmpty ? nil : desc) {
                                dismiss()
                                model.openRepo = created.id
                            }
                        }
                    } label: {
                        Text(model.busy == "Creating repository" ? "Creating…" : "Create on Server")
                            .frame(maxWidth: .infinity)
                    }
                    .disabled(cleanName.isEmpty || model.busy != nil)
                }
            }
            .navigationTitle("New Repository")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
            }
        }
    }
}
