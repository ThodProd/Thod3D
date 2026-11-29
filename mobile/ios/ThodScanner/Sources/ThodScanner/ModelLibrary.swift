import SceneKit
import SwiftUI
import UIKit

struct ModelLibrary: View {
    @State private var files: [URL] = []
    @State private var selected: URL?

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Мои модели")
                .font(.largeTitle.weight(.bold))
                .accessibilityAddTraits(.isHeader)
            if files.isEmpty {
                VStack(spacing: 12) {
                    Image(systemName: "square.stack.3d.up")
                        .font(.system(size: 46, weight: .light))
                        .foregroundStyle(ScannerStyle.accent)
                    Text("Пока нет моделей").font(.headline)
                    Text("Сохранённые сканы появятся здесь.")
                        .font(.subheadline).foregroundStyle(ScannerStyle.muted)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVStack(spacing: 9) {
                        ForEach(files, id: \.self) { file in
                            Button {
                                selected = file
                            } label: {
                                row(file)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
            }
        }
        .padding(.horizontal, 18)
        .padding(.top, 12)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .onAppear { files = ModelFile.list() }
        .sheet(isPresented: Binding(get: { selected != nil }, set: { if !$0 { selected = nil } })) {
            if let selected { ModelDetail(file: selected) }
        }
    }

    private func row(_ file: URL) -> some View {
        HStack(spacing: 13) {
            Image(systemName: "cube")
                .font(.title3.weight(.medium))
                .foregroundStyle(ScannerStyle.accent)
                .frame(width: 45, height: 45)
                .background(ScannerStyle.accent.opacity(0.10), in: RoundedRectangle(cornerRadius: 12))
            VStack(alignment: .leading, spacing: 4) {
                Text(file.deletingPathExtension().lastPathComponent)
                    .font(.headline)
                    .lineLimit(1)
                if let date = try? file.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate {
                    Text(date.formatted(date: .abbreviated, time: .omitted))
                        .font(.caption).foregroundStyle(ScannerStyle.muted)
                }
            }
            Spacer()
            Text(file.pathExtension.uppercased())
                .font(.caption.monospaced().weight(.medium))
                .foregroundStyle(ScannerStyle.muted)
            Image(systemName: "chevron.right").font(.caption.weight(.semibold)).foregroundStyle(ScannerStyle.muted)
        }
        .padding(11)
        .background(ScannerStyle.panel, in: RoundedRectangle(cornerRadius: 15))
        .overlay { RoundedRectangle(cornerRadius: 15).strokeBorder(ScannerStyle.edge) }
    }
}

private struct ModelDetail: View {
    let file: URL
    @Environment(\.dismiss) private var dismiss
    @State private var scene: SCNScene?
    @State private var error: String?
    @State private var share = false
    @State private var export = false
    @State private var send = false

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                VStack(alignment: .leading, spacing: 4) {
                    Text(file.deletingPathExtension().lastPathComponent)
                        .font(.title2.bold()).lineLimit(2)
                    Text(file.pathExtension.uppercased()).font(.caption.monospaced()).foregroundStyle(ScannerStyle.muted)
                }
                Spacer()
                Button { dismiss() } label: {
                    Image(systemName: "xmark.circle.fill").font(.title2)
                }.accessibilityLabel("Закрыть предпросмотр")
            }
            Group {
                if let scene { ScenePreview(scene: scene) }
                else if let error { Text(error).foregroundStyle(ScannerStyle.muted).padding() }
                else { ProgressView() }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(ScannerStyle.panel)
            .clipShape(RoundedRectangle(cornerRadius: 18))
            Button {
                send = true
            } label: {
                Label("Отправить в редактор", systemImage: "qrcode")
            }.buttonStyle(ScanAction(prominent: true))
            HStack(spacing: 10) {
                Button { share = true } label: {
                    Label("Поделиться", systemImage: "square.and.arrow.up")
                }.buttonStyle(ScanAction())
                Button { export = true } label: {
                    Label("В «Файлы»", systemImage: "folder")
                }.buttonStyle(ScanAction())
            }
        }
        .padding(18)
        .background(ScannerStyle.canvas.ignoresSafeArea())
        .task {
            do {
                let model = try await Task.detached { try ModelFile.readPreview(file) }.value
                scene = model.scene()
            } catch {
                self.error = "Предпросмотр недоступен. Файл можно отправить или сохранить."
            }
        }
        .sheet(isPresented: $send) { SendModelView(initialFile: file) }
        .sheet(isPresented: $share) { ShareModel(file: file) }
        .sheet(isPresented: $export) { ExportModel(file: file) }
    }
}

private struct ShareModel: UIViewControllerRepresentable {
    let file: URL

    func makeUIViewController(context: Context) -> UIActivityViewController {
        UIActivityViewController(activityItems: [file], applicationActivities: nil)
    }

    func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}

private struct ExportModel: UIViewControllerRepresentable {
    let file: URL

    func makeUIViewController(context: Context) -> UIDocumentPickerViewController {
        UIDocumentPickerViewController(forExporting: [file], asCopy: true)
    }

    func updateUIViewController(_ controller: UIDocumentPickerViewController, context: Context) {}
}
