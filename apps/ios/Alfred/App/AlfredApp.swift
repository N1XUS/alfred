import SwiftUI

@main
struct AlfredApp: App {
    @State private var model = AppModel()
    @Environment(\.scenePhase) private var phase

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(model)
        }
        .onChange(of: phase) { _, p in
            switch p {
            case .active: Task { await model.didBecomeActive() }
            case .background: model.didEnterBackground()
            default: break
            }
        }
    }
}

struct RootView: View {
    @Environment(AppModel.self) private var model
    @State private var askLocation = false
    @State private var tab = E2EHooks.tab ?? "home"

    var body: some View {
        if !model.isLoaded {
            // The saved pairing is read off the main actor at launch (a moment): no onboarding flash.
            Color(.systemBackground).ignoresSafeArea()
        } else if model.isPaired {
            TabView(selection: $tab) {
                HomeView()
                    .tabItem { Label("Home", systemImage: "house") }
                    .tag("home")
                SettingsView()
                    .tabItem { Label("Settings", systemImage: "gearshape") }
                    .tag("settings")
            }
            .sheet(isPresented: $askLocation) { LocationPermissionView() }
            .task {
                if model.authorization == .notDetermined, !model.trackingPaused { askLocation = true }
            }
        } else {
            OnboardingView()
        }
    }
}
