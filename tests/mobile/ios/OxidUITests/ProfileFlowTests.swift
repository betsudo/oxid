// SPDX-License-Identifier: Apache-2.0

import XCTest

final class ProfileFlowTests: XCTestCase {
    override func setUpWithError() throws {
        continueAfterFailure = false
    }

    @MainActor
    private func scrollTo(_ element: XCUIElement, in application: XCUIApplication) {
        // WKWebView can report a control as hittable when only a tiny strip is
        // visible above Oxid's fixed bottom navigation. Keep content controls
        // clear of that navigation before tapping them.
        let safeBottom = application.frame.maxY - 90
        for _ in 0..<20
            where !element.isHittable || element.frame.maxY > safeBottom
        {
            application.swipeUp()
        }
        XCTAssertTrue(element.isHittable)
        XCTAssertLessThanOrEqual(element.frame.maxY, safeBottom)
    }

    @MainActor
    private func scrollBackTo(_ element: XCUIElement, in application: XCUIApplication) {
        // A completed card can leave a reusable fixture control above the
        // current viewport. Move toward the document start for that case.
        for _ in 0..<20 where !element.isHittable {
            application.swipeDown()
        }
        XCTAssertTrue(element.isHittable)
    }

    @MainActor
    private func waitForSwitch(_ element: XCUIElement, value: String, timeout: TimeInterval = 5) {
        let expectation = XCTNSPredicateExpectation(
            predicate: NSPredicate(format: "value == %@", value),
            object: element
        )
        XCTAssertEqual(XCTWaiter.wait(for: [expectation], timeout: timeout), .completed)
    }

    @MainActor
    private func ensureProfile(in application: XCUIApplication) {
        application.launch()
        let createWallet = application.buttons["Create private wallet"]
        if createWallet.waitForExistence(timeout: 5) {
            createWallet.tap()
            application.buttons["Create and continue"].tap()
            WalletOnboardingFixture.completeDevelopmentRecoveryCeremony(in: application)
        }
        XCTAssertTrue(application.buttons["Scan QR code"].waitForExistence(timeout: 15))
    }

    @MainActor
    private func assertHomeComposition(in application: XCUIApplication) {
        let home = application.buttons["Home"]
        XCTAssertTrue(home.waitForExistence(timeout: 15))
        home.tap()
        XCTAssertTrue(
            application.buttons["Open Wallet for Local (undeployed)"].waitForExistence(timeout: 15)
        )
        for action in ["Receive", "Send", "Present"] {
            XCTAssertTrue(application.buttons[action].exists)
        }
        XCTAssertTrue(application.buttons["Open Documents"].exists)
        XCTAssertFalse(application.buttons["Open Passport Vault"].exists)
        XCTAssertTrue(application.buttons["Open wallet security settings"].exists)
        XCTAssertTrue(application.buttons["See all activity"].exists)
        XCTAssertFalse(application.staticTexts["Backed up"].exists)
    }

    @MainActor
    private func openWalletAndWaitForAutomaticSync(_ application: XCUIApplication) {
        XCTAssertTrue(application.buttons["Wallet"].waitForExistence(timeout: 15))
        application.buttons["Wallet"].tap()
        let activate = application.buttons["Activate protected Midnight account"]
        if activate.waitForExistence(timeout: 3) {
            activate.tap()
        }
        XCTAssertTrue(WalletOnboardingFixture.waitForWalletAddresses(in: application, timeout: 30))
        WalletOnboardingFixture.openWalletNetworkDetails(in: application)
        XCTAssertTrue(application.staticTexts["Up to date"].waitForExistence(timeout: 30))
        XCTAssertTrue(application.staticTexts["DUST"].waitForExistence(timeout: 10))
        XCTAssertTrue(application.staticTexts["NIGHT"].waitForExistence(timeout: 10))
        XCTAssertTrue(application.staticTexts["Shielded"].waitForExistence(timeout: 10))
        XCTAssertFalse(application.buttons["Sync DUST"].exists)
        XCTAssertFalse(application.buttons["Sync shielded assets"].exists)
    }

    @MainActor
    func testSecretModeRearmsAfterBackground() throws {
        let application = XCUIApplication(bundleIdentifier: "io.medianox.oxid")
        ensureProfile(in: application)

        let developmentNotice = application.buttons[
            "Dismiss public genesis wallet notice for this session"
        ]
        if developmentNotice.exists {
            developmentNotice.tap()
        }
        // WebKit does not expose the fixed three-dot header control in every
        // iOS runtime, so activate its stable top-right hit region.
        application.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.15)).tap()
        let settings = application.descendants(matching: .any)["Settings"]
        XCTAssertTrue(settings.waitForExistence(timeout: 10))
        settings.tap()
        let preferences = application.buttons["Open Preferences"]
        XCTAssertTrue(preferences.waitForExistence(timeout: 10))
        preferences.tap()

        let privacy = application.descendants(matching: .any)["Privacy mode"]
        let hide = application.descendants(matching: .any)["Hide private values now"]
        XCTAssertTrue(privacy.waitForExistence(timeout: 10))
        let reveal = application.descendants(matching: .any)[
            "Reveal private values for 10 minutes"
        ]
        XCTAssertFalse(reveal.exists)
        XCTAssertFalse(hide.exists)
        privacy.tap()
        XCTAssertTrue(reveal.waitForExistence(timeout: 10))
        reveal.tap()
        XCTAssertTrue(hide.waitForExistence(timeout: 5))

        XCUIDevice.shared.press(.home)
        application.activate()
        XCTAssertTrue(reveal.waitForExistence(timeout: 10))
        XCTAssertFalse(hide.exists)
        privacy.tap()
        XCTAssertFalse(reveal.exists)
        XCTAssertFalse(hide.exists)
    }

    @MainActor
    func testOnboardingForkAndUnifiedAccountSync() throws {
        let application = XCUIApplication(bundleIdentifier: "io.medianox.oxid")
        application.launch()

        XCTAssertTrue(application.buttons["Create private wallet"].waitForExistence(timeout: 15))
        XCTAssertTrue(application.buttons["Restore from backup"].exists)
        XCTAssertFalse(application.buttons["Create and continue"].exists)
        application.buttons["Create private wallet"].tap()
        XCTAssertTrue(application.buttons["Create and continue"].waitForExistence(timeout: 10))
        application.buttons["Create and continue"].tap()
        XCTAssertTrue(application.buttons["Generate recovery phrase"].waitForExistence(timeout: 10))
        XCTAssertFalse(application.staticTexts.matching(
            NSPredicate(format: "label BEGINSWITH %@", "profile_")
        ).firstMatch.exists)
        WalletOnboardingFixture.completeDevelopmentRecoveryCeremony(in: application)

        XCTAssertTrue(application.buttons["Home"].waitForExistence(timeout: 15))
        openWalletAndWaitForAutomaticSync(application)
    }

    @MainActor
    func testCreatesProfileAndCompletesStandaloneWalletFlow() throws {
        let application = XCUIApplication(bundleIdentifier: "io.medianox.oxid")
        ensureProfile(in: application)
        assertHomeComposition(in: application)
        application.buttons["Present"].tap()
        XCTAssertTrue(
            application.buttons["Use standalone verifier request"]
                .waitForExistence(timeout: 5)
        )
        application.buttons["Home"].tap()
        application.buttons["Receive"].tap()

        XCTAssertTrue(application.staticTexts["Receive assets"].waitForExistence(timeout: 10))
        application.buttons["Close Receive"].firstMatch.tap()
        openWalletAndWaitForAutomaticSync(application)
        let useReceiveAddress = application.buttons["Use my receive address"]

        application.buttons["Home"].tap()
        application.buttons["Receive"].tap()
        let publicSelector = application.descendants(matching: .any)[
            "Use Public receive address"
        ]
        let privateSelector = application.descendants(matching: .any)[
            "Use Private receive address"
        ]
        XCTAssertTrue(publicSelector.waitForExistence(timeout: 10))
        XCTAssertTrue(privateSelector.exists)
        XCTAssertTrue(
            application.images["QR code for Unshielded receive address"]
                .waitForExistence(timeout: 5)
        )

        privateSelector.tap()
        XCTAssertTrue(
            application.images["QR code for Shielded receive address"]
                .waitForExistence(timeout: 5)
        )
        let closeReceiveAfterSwitch = application.buttons["Close Receive"].firstMatch
        XCTAssertTrue(closeReceiveAfterSwitch.waitForExistence(timeout: 5))
        XCTAssertTrue(closeReceiveAfterSwitch.isHittable)
        closeReceiveAfterSwitch.tap()
        XCTAssertTrue(application.buttons["Receive"].waitForExistence(timeout: 5))

        application.buttons["Wallet"].tap()
        application.buttons["Send"].tap()
        XCTAssertTrue(useReceiveAddress.waitForExistence(timeout: 10))
        scrollTo(useReceiveAddress, in: application)
        useReceiveAddress.tap()
        let continueToAmount = application.buttons["Continue to transfer amount"]
        XCTAssertTrue(continueToAmount.waitForExistence(timeout: 5))
        scrollTo(continueToAmount, in: application)
        continueToAmount.tap()

        let shieldedTransfer = application.switches["Use shielded NIGHT transfer"]
        XCTAssertTrue(shieldedTransfer.waitForExistence(timeout: 5))
        scrollTo(shieldedTransfer, in: application)
        shieldedTransfer.tap()
        waitForSwitch(shieldedTransfer, value: "1")

        let amount = application.textFields["Amount in NIGHT"]
        XCTAssertTrue(amount.exists)
        scrollTo(amount, in: application)
        amount.tap()
        // The iOS 26 simulator keyboard drops the decimal separator from
        // `typeText("1.5")`; use an exact whole NIGHT for this interaction
        // smoke while Rust unit tests retain fractional conversion coverage.
        amount.typeText("1")
        // The numeric keyboard overlaps the lower WKWebView controls. Blur the
        // field through the fixed, non-interactive center of the app header so
        // the following tap reaches the review button instead of a keypad key.
        application.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.08)).tap()
        let review = application.buttons["Review exact transfer"]
        scrollTo(review, in: application)
        review.tap()

        let continueToConfirm = application.buttons["Continue to NIGHT transfer confirmation"]
        XCTAssertTrue(continueToConfirm.waitForExistence(timeout: 10))
        scrollTo(continueToConfirm, in: application)
        continueToConfirm.tap()
        let authorize = application.buttons["Authorize reviewed NIGHT transfer"]
        XCTAssertTrue(authorize.waitForExistence(timeout: 10))
        scrollTo(authorize, in: application)
        authorize.tap()
        let submit = application.buttons["Prove and submit NIGHT transfer"]
        XCTAssertTrue(submit.waitForExistence(timeout: 10))
        scrollTo(submit, in: application)
        submit.tap()
        let cancelSubmission = application.buttons["Cancel NIGHT transfer submission"]
        if cancelSubmission.waitForExistence(timeout: 5) {
            cancelSubmission.tap()
            let retrySubmission = application.buttons["Retry safely — nothing was broadcast"]
            XCTAssertTrue(retrySubmission.waitForExistence(timeout: 5))
            retrySubmission.tap()
            XCTAssertTrue(submit.waitForExistence(timeout: 5))
            scrollTo(submit, in: application)
            submit.tap()
        }
        XCTAssertTrue(application.staticTexts["Transfer confirmed"].waitForExistence(timeout: 15))

        let documents = application.buttons["Documents"]
        XCTAssertTrue(documents.waitForExistence(timeout: 5))
        documents.tap()
        let manageIdentities = application.buttons["Manage identities"]
        XCTAssertTrue(manageIdentities.waitForExistence(timeout: 5))
        manageIdentities.tap()
        let createDid = application.buttons["Create a DID"]
        XCTAssertTrue(createDid.waitForExistence(timeout: 5))
        createDid.tap()
        XCTAssertTrue(application.staticTexts["standalone-1"].waitForExistence(timeout: 10))
        XCTAssertTrue(
            application.descendants(matching: .any)["Manage this DID"]
                .waitForExistence(timeout: 5)
        )
        let demoLogin = application.buttons["Use standalone login request"]
        XCTAssertTrue(demoLogin.waitForExistence(timeout: 5))
        scrollTo(demoLogin, in: application)
        demoLogin.tap()
        let previewLogin = application.buttons["Preview login request"]
        scrollTo(previewLogin, in: application)
        previewLogin.tap()
        XCTAssertTrue(application.staticTexts["DID authentication preview"].waitForExistence(timeout: 10))
        XCTAssertTrue(application.staticTexts["Who is asking?"].exists)
        XCTAssertTrue(application.staticTexts["What will you prove?"].exists)
        XCTAssertTrue(application.staticTexts["Which identity?"].exists)
        XCTAssertTrue(application.staticTexts["Why is it requested?"].exists)
        XCTAssertTrue(application.staticTexts["Unverified endpoint"].exists)
        XCTAssertTrue(
            application.staticTexts[
                "Control of the selected managed DID. No credential or document claims will be disclosed."
            ].exists
        )
        let loginConsent = application.descendants(matching: .any)["Consent to DID authentication"]
        XCTAssertTrue(loginConsent.waitForExistence(timeout: 5))
        loginConsent.tap()
        let authenticate = application.buttons["Authenticate with DID"]
        scrollTo(authenticate, in: application)
        authenticate.tap()
        XCTAssertTrue(
            application.staticTexts["DID authentication succeeded and the standalone verifier independently validated the proof."]
                .waitForExistence(timeout: 10)
        )
        let resolveDid = application.buttons["Resolve and save"]
        XCTAssertTrue(resolveDid.waitForExistence(timeout: 5))
        scrollTo(resolveDid, in: application)
        resolveDid.tap()
        XCTAssertTrue(application.staticTexts["standalone-fixture-v2"].waitForExistence(timeout: 10))

        let credentials = application.buttons["Documents"]
        XCTAssertTrue(credentials.waitForExistence(timeout: 5))
        credentials.tap()
        let addDocument = application.buttons["Add document"]
        XCTAssertTrue(addDocument.waitForExistence(timeout: 5))
        addDocument.tap()
        let demoOffer = application.buttons["Use demo OID4VCI offer"]
        XCTAssertTrue(demoOffer.waitForExistence(timeout: 5))
        scrollTo(demoOffer, in: application)
        demoOffer.tap()
        let previewOffer = application.buttons["Preview credential offer"]
        scrollTo(previewOffer, in: application)
        previewOffer.tap()
        XCTAssertTrue(application.staticTexts["Digital Passport"].waitForExistence(timeout: 10))
        XCTAssertTrue(application.staticTexts["Credential offer preview"].waitForExistence(timeout: 5))
        XCTAssertTrue(application.staticTexts["Who is issuing it?"].exists)
        XCTAssertTrue(application.staticTexts["What will you receive?"].exists)
        XCTAssertTrue(application.staticTexts["Which identity receives it?"].exists)
        XCTAssertTrue(application.staticTexts["Why add it?"].exists)
        XCTAssertTrue(application.staticTexts["Unverified endpoint"].exists)
        XCTAssertTrue(application.staticTexts.matching(
            NSPredicate(format: "label BEGINSWITH %@ OR label BEGINSWITH %@", "https://", "http://")
        ).firstMatch.exists)
        let consent = application.descendants(matching: .any)["Consent to credential issuance"]
        XCTAssertTrue(consent.waitForExistence(timeout: 5))
        consent.tap()
        let issueCredential = application.buttons["Accept and issue credential"]
        scrollTo(issueCredential, in: application)
        issueCredential.tap()
        XCTAssertTrue(
            application.staticTexts["Credential issued, verified, and stored in the protected inventory."]
                .waitForExistence(timeout: 10)
        )
        XCTAssertTrue(
            application.staticTexts[
                "Credential policy · issuer passed · time passed · trust passed · revocation not checked"
            ].waitForExistence(timeout: 10)
        )
        XCTAssertTrue(application.staticTexts["Valid"].waitForExistence(timeout: 10))
        XCTAssertFalse(application.staticTexts["Alice"].exists)
        XCTAssertFalse(application.staticTexts["Example"].exists)
        let revealFirst = application.buttons["Reveal First name locally"]
        scrollTo(revealFirst, in: application)
        revealFirst.tap()
        XCTAssertTrue(application.staticTexts["Alice"].waitForExistence(timeout: 5))
        let hideFirst = application.buttons["Hide First name"]
        XCTAssertTrue(hideFirst.waitForExistence(timeout: 5))
        hideFirst.tap()
        XCTAssertFalse(application.staticTexts["Alice"].exists)
        let revealLast = application.buttons["Reveal Last name locally"]
        scrollTo(revealLast, in: application)
        revealLast.tap()
        XCTAssertTrue(application.staticTexts["Example"].waitForExistence(timeout: 5))
        let hideLast = application.buttons["Hide Last name"]
        XCTAssertTrue(hideLast.waitForExistence(timeout: 5))
        hideLast.tap()
        XCTAssertFalse(application.staticTexts["Example"].exists)
        XCTAssertTrue(application.textFields["Age threshold"].exists)
        let previewDisclosure = application.buttons["Preview disclosure plan"]
        scrollTo(previewDisclosure, in: application)
        previewDisclosure.tap()
        XCTAssertTrue(
            application.staticTexts["Disclosure preview ready · local preview only · no presentation generated"]
                .waitForExistence(timeout: 5)
        )
        let reverify = application.buttons["Reverify"]
        scrollTo(reverify, in: application)
        reverify.tap()
        XCTAssertTrue(reverify.waitForExistence(timeout: 10))

        // The standalone credential ID commits to its issuance second. Issue
        // another after that boundary so the presentation request has two
        // distinct matching credentials to choose between.
        Thread.sleep(forTimeInterval: 1.2)
        scrollBackTo(demoOffer, in: application)
        demoOffer.tap()
        scrollTo(previewOffer, in: application)
        previewOffer.tap()
        XCTAssertTrue(
            application.staticTexts["Credential offer preview"].waitForExistence(timeout: 5)
        )
        scrollTo(consent, in: application)
        consent.tap()
        scrollTo(issueCredential, in: application)
        issueCredential.tap()
        XCTAssertTrue(
            application.staticTexts["Credential issued, verified, and stored in the protected inventory."]
                .waitForExistence(timeout: 10)
        )
        application.buttons["Documents"].tap()
        let present = application.buttons["Present"]
        XCTAssertTrue(present.waitForExistence(timeout: 5))
        present.tap()
        let verifierRequest = application.buttons["Use standalone verifier request"]
        XCTAssertTrue(verifierRequest.waitForExistence(timeout: 5))
        scrollTo(verifierRequest, in: application)
        verifierRequest.tap()
        let previewPresentation = application.buttons["Preview presentation request"]
        scrollTo(previewPresentation, in: application)
        previewPresentation.tap()
        XCTAssertTrue(application.staticTexts["Presentation preview"].waitForExistence(timeout: 10))
        XCTAssertTrue(application.staticTexts["Who is asking?"].exists)
        XCTAssertTrue(application.staticTexts["What will be shared?"].exists)
        XCTAssertTrue(application.staticTexts["Which document?"].exists)
        XCTAssertTrue(application.staticTexts["Why is it requested?"].exists)
        XCTAssertTrue(application.staticTexts["Unverified endpoint"].exists)
        XCTAssertTrue(
            application.staticTexts[
                "Confirms you're over 18. Your date of birth will not be shared."
            ].exists
        )
        XCTAssertTrue(
            application.staticTexts["No presentation or vp_token has been generated."]
                .waitForExistence(timeout: 5)
        )
        let presentationConsent = application.descendants(matching: .any)["Consent to credential presentation"]
        XCTAssertTrue(presentationConsent.waitForExistence(timeout: 5))
        XCTAssertFalse(presentationConsent.isEnabled)
        let matchingCredentials = application.descendants(matching: .any).matching(
            NSPredicate(format: "label BEGINSWITH %@", "Use Digital Passport issued by")
        )
        XCTAssertEqual(matchingCredentials.count, 2)
        let secondCredential = matchingCredentials.element(boundBy: 1)
        scrollTo(secondCredential, in: application)
        secondCredential.tap()
        let consentEnabled = expectation(
            for: NSPredicate(format: "enabled == true"),
            evaluatedWith: presentationConsent
        )
        wait(for: [consentEnabled], timeout: 5)
        scrollTo(presentationConsent, in: application)
        presentationConsent.tap()
        let presentCredential = application.buttons["Share proof"]
        scrollTo(presentCredential, in: application)
        presentCredential.tap()
        XCTAssertTrue(
            application.staticTexts["The holder authorized this exact presentation, but Compact proving is unavailable. No presentation or vp_token was generated."]
                .waitForExistence(timeout: 10)
        )
        XCTAssertTrue(application.staticTexts["Valid"].waitForExistence(timeout: 10))
        XCTAssertFalse(application.staticTexts["Alice"].exists)
        XCTAssertFalse(application.staticTexts["Example"].exists)

        application.terminate()
        application.launch()

        assertHomeComposition(in: application)
        application.buttons["Wallet"].tap()
        let relaunchActivate = application.buttons["Activate protected Midnight account"]
        if relaunchActivate.waitForExistence(timeout: 3) {
            relaunchActivate.tap()
        }
        XCTAssertTrue(application.staticTexts["Transfer included"].waitForExistence(timeout: 15))
        documents.tap()
        XCTAssertTrue(manageIdentities.waitForExistence(timeout: 5))
        manageIdentities.tap()
        XCTAssertTrue(application.staticTexts["standalone-fixture-v2"].waitForExistence(timeout: 10))
        XCTAssertTrue(application.staticTexts["standalone-1"].waitForExistence(timeout: 10))
        credentials.tap()
        XCTAssertTrue(application.staticTexts["Digital Passport"].waitForExistence(timeout: 10))
        let openDocument = application.buttons["Open Digital Passport document details"]
        XCTAssertTrue(openDocument.waitForExistence(timeout: 5))
        openDocument.tap()
        XCTAssertTrue(application.buttons["Back to documents"].waitForExistence(timeout: 5))
        XCTAssertTrue(application.buttons["Reveal First name locally"].waitForExistence(timeout: 5))
        XCTAssertTrue(application.buttons["Preview disclosure plan"].exists)
        XCTAssertFalse(application.staticTexts["Alice"].exists)
        XCTAssertFalse(application.staticTexts["Example"].exists)
        XCTAssertTrue(application.buttons["Reverify"].waitForExistence(timeout: 5))
        XCTAssertTrue(application.buttons["Home"].exists)
        XCTAssertFalse(application.buttons["Create and continue"].exists)
    }

    @MainActor
    func testIdentityConsentCeremoniesInStandaloneMode() throws {
        let application = XCUIApplication(bundleIdentifier: "io.medianox.oxid")
        ensureProfile(in: application)

        application.buttons["Wallet"].tap()
        let activateAccount = application.buttons["Activate protected Midnight account"]
        if activateAccount.waitForExistence(timeout: 2) {
            activateAccount.tap()
            XCTAssertTrue(
                WalletOnboardingFixture.waitForWalletAddresses(in: application, timeout: 15)
            )
        }
        application.buttons["Documents"].tap()
        let manageIdentities = application.buttons["Manage identities"]
        XCTAssertTrue(manageIdentities.waitForExistence(timeout: 10))
        manageIdentities.tap()
        if !application.descendants(matching: .any)["Manage this DID"]
            .waitForExistence(timeout: 2)
        {
            let createDid = application.buttons["Create a DID"]
            XCTAssertTrue(createDid.waitForExistence(timeout: 5))
            createDid.tap()
            XCTAssertTrue(application.staticTexts["standalone-1"].waitForExistence(timeout: 10))
            XCTAssertTrue(
                application.descendants(matching: .any)["Manage this DID"]
                    .waitForExistence(timeout: 10)
            )
        }

        let demoLogin = application.buttons["Use standalone login request"]
        XCTAssertTrue(demoLogin.waitForExistence(timeout: 5))
        scrollTo(demoLogin, in: application)
        demoLogin.tap()
        let previewLogin = application.buttons["Preview login request"]
        scrollTo(previewLogin, in: application)
        previewLogin.tap()
        XCTAssertTrue(
            application.staticTexts["DID authentication preview"]
                .waitForExistence(timeout: 10)
        )
        for heading in [
            "Who is asking?", "What will you prove?", "Which identity?",
            "Why is it requested?", "Unverified endpoint",
        ] {
            XCTAssertTrue(application.staticTexts[heading].exists)
        }
        XCTAssertTrue(
            application.staticTexts[
                "Control of the selected managed DID. No credential or document claims will be disclosed."
            ].exists
        )
        let loginConsent = application.descendants(matching: .any)["Consent to DID authentication"]
        scrollTo(loginConsent, in: application)
        loginConsent.tap()
        let authenticate = application.buttons["Authenticate with DID"]
        scrollTo(authenticate, in: application)
        authenticate.tap()
        XCTAssertTrue(
            application.staticTexts[
                "DID authentication succeeded and the standalone verifier independently validated the proof."
            ].waitForExistence(timeout: 10)
        )

        application.buttons["Documents"].tap()
        let hadCredential = application.staticTexts["Valid"].waitForExistence(timeout: 2)
        let addDocument = application.buttons["Add document"]
        XCTAssertTrue(addDocument.waitForExistence(timeout: 5))
        addDocument.tap()
        let demoOffer = application.buttons["Use demo OID4VCI offer"]
        XCTAssertTrue(demoOffer.waitForExistence(timeout: 5))
        scrollTo(demoOffer, in: application)
        demoOffer.tap()
        let previewOffer = application.buttons["Preview credential offer"]
        scrollTo(previewOffer, in: application)
        previewOffer.tap()
        XCTAssertTrue(
            application.staticTexts["Credential offer preview"].waitForExistence(timeout: 10)
        )
        for heading in [
            "Who is issuing it?", "What will you receive?",
            "Which identity receives it?", "Why add it?", "Unverified endpoint",
        ] {
            XCTAssertTrue(application.staticTexts[heading].exists)
        }
        XCTAssertTrue(application.staticTexts.matching(
            NSPredicate(format: "label BEGINSWITH %@ OR label BEGINSWITH %@", "https://", "http://")
        ).firstMatch.exists)
        if hadCredential {
            let refuseOffer = application.buttons["Refuse offer"]
            scrollTo(refuseOffer, in: application)
            refuseOffer.tap()
            XCTAssertTrue(
                application.staticTexts[
                    "Credential offer refused; ephemeral protocol secrets were discarded."
                ].waitForExistence(timeout: 10)
            )
        } else {
            let issuanceConsent = application.descendants(matching: .any)[
                "Consent to credential issuance"
            ]
            scrollTo(issuanceConsent, in: application)
            issuanceConsent.tap()
            let issueCredential = application.buttons["Accept and issue credential"]
            scrollTo(issueCredential, in: application)
            issueCredential.tap()
            XCTAssertTrue(
                application.staticTexts[
                    "Credential issued, verified, and stored in the protected inventory."
                ].waitForExistence(timeout: 10)
            )
        }

        application.buttons["Documents"].tap()
        let present = application.buttons["Present"]
        XCTAssertTrue(present.waitForExistence(timeout: 5))
        present.tap()
        let verifierRequest = application.buttons["Use standalone verifier request"]
        XCTAssertTrue(verifierRequest.waitForExistence(timeout: 5))
        scrollTo(verifierRequest, in: application)
        verifierRequest.tap()
        let previewPresentation = application.buttons["Preview presentation request"]
        scrollTo(previewPresentation, in: application)
        previewPresentation.tap()
        XCTAssertTrue(
            application.staticTexts["Presentation preview"].waitForExistence(timeout: 10)
        )
        for heading in [
            "Who is asking?", "What will be shared?", "Which document?",
            "Why is it requested?", "Unverified endpoint",
        ] {
            XCTAssertTrue(application.staticTexts[heading].exists)
        }
        XCTAssertTrue(
            application.staticTexts[
                "Confirms you're over 18. Your date of birth will not be shared."
            ].exists
        )
        let ageClaim = application.descendants(matching: .any)["Age over 18, required"]
        XCTAssertTrue(ageClaim.exists)
        XCTAssertFalse(ageClaim.isEnabled)
        let presentationConsent = application.descendants(matching: .any)[
            "Consent to credential presentation"
        ]
        if !presentationConsent.isEnabled {
            let matchingCredential = application.descendants(matching: .any).matching(
                NSPredicate(format: "label BEGINSWITH %@", "Use Digital Passport issued by")
            ).firstMatch
            scrollTo(matchingCredential, in: application)
            matchingCredential.tap()
        }
        scrollTo(presentationConsent, in: application)
        presentationConsent.tap()
        let shareProof = application.buttons["Share proof"]
        scrollTo(shareProof, in: application)
        shareProof.tap()
        XCTAssertTrue(
            application.staticTexts[
                "The holder authorized this exact presentation, but Compact proving is unavailable. No presentation or vp_token was generated."
            ].waitForExistence(timeout: 10)
        )
        XCTAssertTrue(
            application.staticTexts[
                "Presentation failed. No presentation or vp_token was generated. Review the message above, then preview a new request."
            ].exists
        )
    }

    @MainActor
    func testSimulatorScannerFailsClosedWithoutImportingARequest() throws {
        let application = XCUIApplication(bundleIdentifier: "io.medianox.oxid")
        application.launch()

        let createWallet = application.buttons["Create private wallet"]
        if createWallet.waitForExistence(timeout: 5) {
            createWallet.tap()
            application.buttons["Create and continue"].tap()
            WalletOnboardingFixture.completeDevelopmentRecoveryCeremony(in: application)
        }

        let scanIdentityRequest = application.buttons["Scan"]
        XCTAssertTrue(scanIdentityRequest.waitForExistence(timeout: 15))
        scanIdentityRequest.tap()
        XCTAssertTrue(
            application.staticTexts[
                "Camera scanning is unavailable here. Paste or load the request in the identity page instead."
            ].waitForExistence(timeout: 5)
        )
        XCTAssertFalse(
            application.staticTexts[
                "QR recognized as a credential offer. Review the request before consent."
            ].exists
        )
    }

    @MainActor
    func testAppLinksRouteColdAndWarmWithoutConsent() throws {
        let application = XCUIApplication(bundleIdentifier: "io.medianox.oxid")
        ensureProfile(in: application)

        let offer = try XCTUnwrap(URL(
            string: "openid-credential-offer://?credential_offer=%7B%7D"
        ))
        application.open(offer)
        XCTAssertTrue(
            application.staticTexts[
                "App link recognized as a credential offer. Review the request before consent."
            ].waitForExistence(timeout: 10)
        )
        XCTAssertTrue(application.buttons["Dismiss identity request"].exists)
        XCTAssertTrue(application.staticTexts["Credentials"].exists)
        application.buttons["Dismiss identity request"].tap()

        let login = try XCTUnwrap(URL(string:
            "openid4vp://authorize?client_id=http%3A%2F%2F127.0.0.1%3A32192%2Fverifier&request_uri=http%3A%2F%2F127.0.0.1%3A32192%2Fverifier%2Frequest"
        ))
        application.open(login)
        XCTAssertTrue(
            application.staticTexts[
                "App link recognized as a DID login request. Review the request before consent."
            ].waitForExistence(timeout: 10)
        )
        XCTAssertTrue(application.staticTexts["Manage identities"].exists)
        application.buttons["Dismiss identity request"].tap()

        application.terminate()
        application.open(offer)
        XCTAssertTrue(
            application.staticTexts[
                "App link recognized as a credential offer. Review the request before consent."
            ].waitForExistence(timeout: 15)
        )
        XCTAssertTrue(application.buttons["Dismiss identity request"].exists)
    }

    @MainActor
    func testNativePublicAddressCopyAndShare() throws {
        let application = XCUIApplication(bundleIdentifier: "io.medianox.oxid")
        ensureProfile(in: application)
        application.buttons["Wallet"].tap()

        let activate = application.buttons["Activate protected Midnight account"]
        if activate.waitForExistence(timeout: 5) {
            activate.tap()
        }

        XCTAssertTrue(
            WalletOnboardingFixture.waitForWalletAddresses(in: application, timeout: 15)
        )
        application.buttons["Home"].tap()
        application.buttons["Receive"].tap()
        XCTAssertTrue(application.staticTexts["Receive NIGHT"].waitForExistence(timeout: 10))

        let copy = application.buttons["Copy Unshielded receive address"]
        XCTAssertTrue(copy.waitForExistence(timeout: 15))
        copy.tap()
        XCTAssertTrue(
            application.staticTexts[
                "Public receive address copied to the native clipboard."
            ].waitForExistence(timeout: 5)
        )

        let share = application.buttons["Share Unshielded receive address"]
        XCTAssertTrue(share.exists)
        share.tap()
        XCTAssertTrue(
            application.otherElements["ActivityListView"].waitForExistence(timeout: 5)
        )
        let dismiss = application.otherElements["PopoverDismissRegion"]
        if dismiss.exists { dismiss.tap() }
        application.buttons["Close Receive"].firstMatch.tap()
        XCTAssertTrue(application.buttons["Receive"].waitForExistence(timeout: 5))
    }

}
