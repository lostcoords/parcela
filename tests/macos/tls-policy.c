// All settings are in memory. Never write to a real trust domain.
#include "../../src/machine/trust/apple.c"
#include <stdio.h>
#define CHECK(x) do { if (!(x)) { fprintf(stderr,"Failed: %s\n", #x); return 1; } } while (0)

static bool inspect_named(SecPolicyRef policy, int32_t value, bool extra, int count, CFStringRef name) {
    CFMutableDictionaryRef rule = CFDictionaryCreateMutable(NULL, 0,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    if (policy) CFDictionarySetValue(rule, kSecTrustSettingsPolicy, policy);
    if (name) CFDictionarySetValue(rule, CFSTR("kSecTrustSettingsPolicyName"), name);
    if (value) {
        CFNumberRef number = CFNumberCreate(NULL, kCFNumberSInt32Type, &value);
        CFDictionarySetValue(rule, kSecTrustSettingsResult, number);
        CFRelease(number);
    }
    if (extra) CFDictionarySetValue(rule, kSecTrustSettingsPolicyString, CFSTR("sample.localhost"));
    const void *rules[] = {rule, rule};
    CFArrayRef items = CFArrayCreate(NULL, rules, count, &kCFTypeArrayCallBacks);
    bool ok = tls_root(items);
    CFRelease(items);
    CFRelease(rule);
    return ok;
}

static bool inspect(SecPolicyRef policy, int32_t value, bool extra, int count) {
    return inspect_named(policy, value, extra, count, NULL);
}

int main(void) {
    SecPolicyRef tls = SecPolicyCreateSSL(true, NULL);
    SecPolicyRef client = SecPolicyCreateSSL(false, NULL);
    SecPolicyRef other = SecPolicyCreateBasicX509();
    SecPolicyRef scoped = SecPolicyCreateSSL(true, CFSTR("sample.localhost"));
    int32_t root = kSecTrustSettingsResultTrustRoot;
    CFStringRef server = CFSTR("sslServer");
    CHECK(inspect_named(tls, 0, false, 1, server));
    CHECK(inspect_named(tls, root, false, 1, server));
    CHECK(!inspect_named(tls, root, false, 1, CFSTR("sslClient")));
    CHECK(!inspect_named(client, root, false, 1, server));
    CHECK(!inspect_named(scoped, root, false, 1, server));
    CHECK(!inspect_named(tls, root, true, 1, server));
    CHECK(!inspect_named(tls, kSecTrustSettingsResultDeny, false, 1, server));
    CHECK(inspect(tls, root, false, 1));
    CHECK(inspect(tls, 0, false, 1));
    CHECK(!inspect(NULL, root, false, 1));
    CHECK(!inspect(client, root, false, 1));
    CHECK(!inspect(other, root, false, 1));
    CHECK(!inspect(scoped, root, false, 1));
    CHECK(!inspect(tls, kSecTrustSettingsResultDeny, false, 1));
    CHECK(!inspect(tls, root, true, 1));
    CHECK(!inspect(tls, root, false, 0));
    CHECK(!inspect(tls, root, false, 2));
    CFRelease(tls);
    CFRelease(client);
    CFRelease(other);
    CFRelease(scoped);
    puts("PASS only one unqualified server TLS trust rule is recognized");
    return 0;
}
