import SwiftUI
import UniformTypeIdentifiers

/// Import key (M8a): an OpenSSH private key from Files or the clipboard (`KeyImport`: at most 64 KiB, never shown), with a
/// passphrase prompt for encrypted files. The key is parsed by the helper (`KeyStore.importKey`, off the main actor: an
/// encrypted file's derivation takes from tens of milliseconds to seconds), with Import shown as progress and the form
/// disabled meanwhile. Cancel (or the sheet going away otherwise) abandons it: the parse runs to its end and nothing is
/// stored.
struct ImportKeySheet: View {
    let imported: (KeyRecord) -> Void
    @Environment(HostSessions.self) private var sessions
    @Environment(\.dismiss) private var dismiss
    @State private var label = ""
    @State private var source: Source?
    /// The file or paste being read, if any.
    @State private var reading: Task<Void, Never>?
    @State private var choosing = false
    @State private var askingPassphrase = false
    @State private var passphrase = ""
    @State private var failure: String?
    /// The import in progress, if any.
    @State private var importing: Task<Void, Never>?

    /// Where the key came from, with its bytes.
    private struct Source {
        enum Origin { case file(String), pasted }
        let origin: Origin
        let data: Data
        var title: String { switch origin { case .file(let name): name; case .pasted: "Pasted key" } }
        var symbol: String { switch origin { case .file: "doc"; case .pasted: "doc.on.clipboard" } }
    }

    var body: some View {
        NavigationStack {
            Form {
                Group {
                    Section("Name") {
                        TextField("id_ed25519", text: $label).textInputAutocapitalization(.never).autocorrectionDisabled()
                    }
                    Section {
                        if let source {
                            Label(source.title, systemImage: source.symbol).lineLimit(1).truncationMode(.middle)
                            Button("Remove", role: .destructive) { self.source = nil }
                        } else {
                            Button("Choose File…", systemImage: "folder") { choosing = true }
                            // The system's paste button, never a text view: no keyboard, autocorrection or selection menu gets
                            // the key, and it is not drawn on the screen.
                            // Not LabeledContent: its label would replace the button's own for VoiceOver.
                            HStack {
                                Text("From the clipboard")
                                Spacer()
                                PasteButton(supportedContentTypes: [.utf8PlainText]) { items in
                                    guard let item = items.first else { return }
                                    read(.pasted) { try await KeyImport.read(item) }
                                }
                                .buttonBorderShape(.capsule)
                            }
                        }
                    } header: {
                        Text("Private key")
                    } footer: {
                        Text("Choose or paste an OpenSSH private key or an unencrypted PKCS#8 ML-DSA seed. It is stored in the Keychain on this \(MobileDevice.name) and can be used after the first unlock, even while locked.")
                    }
                    if let failure {
                        Section { Text(failure).foregroundStyle(.red) }
                    }
                }
                .schemeRows()
            }
            .schemeForm()
            .disabled(importing != nil)
            .navigationTitle("Import key")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") {
                        importing?.cancel()
                        dismiss()
                    }
                }
                ToolbarItem(placement: .confirmationAction) {
                    if importing != nil {
                        ProgressView().accessibilityLabel("Importing")
                    } else {
                        Button("Import") { run(passphrase: nil) }.disabled(source == nil || reading != nil)
                    }
                }
            }
            .fileImporter(isPresented: $choosing, allowedContentTypes: [.data, .text, .item]) { result in
                switch result {
                case .success(let url):
                    read(.file(url.lastPathComponent)) { try await KeyImport.read(url) }
                case .failure(let error):
                    failure = error.localizedDescription
                }
            }
            .alert("Passphrase", isPresented: $askingPassphrase) {
                SecureField("Passphrase", text: $passphrase)
                Button("Cancel", role: .cancel) { passphrase = "" }
                Button("Import") { run(passphrase: passphrase) }
            } message: {
                Text("This key is protected by a passphrase. It is kept in the Keychain with the key.")
            }
        }
        .interactiveDismissDisabled(importing != nil)
        .onDisappear {
            importing?.cancel()
            reading?.cancel()
        }
        .privacyCovered()
    }

    private func read(_ origin: Source.Origin, _ bytes: @escaping @MainActor () async throws -> Data) {
        reading?.cancel()
        failure = nil
        reading = Task {
            let result: Result<Data, any Error>
            do { result = .success(try await bytes()) } catch { result = .failure(error) }
            // Another choice, or the sheet went away.
            guard !Task.isCancelled else { return }
            reading = nil
            switch result {
            case .success(let data): source = Source(origin: origin, data: data)
            case .failure(OpenSSHKeyError.tooLarge): failure = OpenSSHKeyError.tooLarge.localizedDescription
            case .failure: failure = "This can't be read as a key."
            }
        }
    }

    private func run(passphrase: String?) {
        guard let contents = source?.data, importing == nil else { return }
        failure = nil
        let keys = sessions.keys, label = label
        importing = Task {
            defer { importing = nil }
            do {
                let key = try await keys.importKey(contents, label: label, passphrase: passphrase)
                self.passphrase = ""
                imported(key)
                dismiss()
            } catch is CancellationError {
                // Abandoned (Cancel, or the sheet went away): nothing was stored, nothing to show.
            } catch OpenSSHKeyError.passphraseRequired {
                askingPassphrase = true
            } catch {
                failure = error.localizedDescription
            }
        }
    }
}

/// Create key (M8a): ED25519 in the Keychain by default, or P-256 in the Secure Enclave.
struct CreateKeySheet: View {
    let created: (KeyRecord) -> Void
    @Environment(HostSessions.self) private var sessions
    @Environment(\.dismiss) private var dismiss
    @State private var label = "iphone"
    @State private var enclave = false
    @State private var failure: String?

    var body: some View {
        NavigationStack {
            Form {
                Group {
                    Section("Name") {
                        TextField("iphone", text: $label).textInputAutocapitalization(.never).autocorrectionDisabled()
                    }
                    Section {
                        Picker("Type", selection: $enclave) {
                            Text("ED25519").tag(false)
                            Text("Secure Enclave P-256").tag(true)
                        }
                        .pickerStyle(.inline)
                        .labelsHidden()
                    } header: {
                        Text("Type")
                    } footer: {
                        Text(sessions.keys.secureEnclaveAvailable
                             ? "ED25519 can sign while locked after the first unlock. A Secure Enclave key requires Face ID and never leaves this \(MobileDevice.name) and is offered as ecdsa-sha2-nistp256."
                             : "This \(MobileDevice.name) has no Secure Enclave available, so the key is ED25519.")
                    }
                    .disabled(!sessions.keys.secureEnclaveAvailable)
                    if let failure {
                        Section { Text(failure).foregroundStyle(.red) }
                    }
                }
                .schemeRows()
            }
            .schemeForm()
            .navigationTitle("Create key")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Create") { create() }.disabled(label.trimmingCharacters(in: .whitespaces).isEmpty)
                }
            }
        }
    }

    private func create() {
        let label = label.trimmingCharacters(in: .whitespaces)
        Task { @MainActor in
            do {
                let key = enclave ? try await sessions.keys.generateSecureEnclaveP256(label: label)
                                  : try await sessions.keys.generateED25519(label: label)
                created(key)
                dismiss()
            } catch {
                failure = error.localizedDescription
            }
        }
    }
}

extension View {
    /// Every key presentation shares the same metadata failure, without presenting an incomplete sheet.
    func keyMetadata(_ keys: KeyStore) -> some View {
        alert("Couldn’t read key information", isPresented: Binding(get: { keys.metadataError != nil }, set: { if !$0 { keys.metadataError = nil } })) {
            Button("OK", role: .cancel) {}
        } message: { Text(keys.metadataError ?? "") }
    }
}
