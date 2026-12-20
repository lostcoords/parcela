// Open Directory is the authority for local identities on macOS. Ask only
// for enrollment attributes. Never return credentials or scan home paths.
#import <Foundation/Foundation.h>
#import <OpenDirectory/OpenDirectory.h>
#include <unistd.h>

static ODNode *local_node(void) {
    return [ODNode nodeWithSession:[ODSession defaultSession] name:@"/Local/Default" error:NULL];
}

static char *json(id object) {
    NSData *data = [NSJSONSerialization dataWithJSONObject:object options:0 error:NULL];
    return data ? strndup(data.bytes, data.length) : NULL;
}

static NSString *const hidden = @"dsAttrTypeNative:IsHidden";

static NSDictionary *details(ODRecord *record, NSArray *attrs) {
    NSDictionary *values = [record recordDetailsForAttributes:attrs error:NULL];
    if (!values) return nil;
    NSMutableDictionary *result = [NSMutableDictionary dictionary];
    for (NSString *key in attrs) {
        NSArray *list = values[key];
        if (list.count) result[[key componentsSeparatedByString:@":"].lastObject] = list;
    }
    return result;
}

static NSArray *lookup(ODNode *node, NSString *type, NSString *attribute, NSString *value, NSArray *attrs) {
    ODQuery *query = [ODQuery queryWithNode:node forRecordTypes:type attribute:attribute
                                  matchType:value ? kODMatchEqualTo : kODMatchAny
                                queryValues:value returnAttributes:attrs maximumResults:0 error:NULL];
    return [query resultsAllowingPartial:NO error:NULL];
}

char *parcela_local_user(const char *login) {
    @autoreleasepool {
        NSString *name = [NSString stringWithUTF8String:login];
        NSArray *attrs = @[kODAttributeTypeRecordName, kODAttributeTypeUniqueID, kODAttributeTypePrimaryGroupID,
                           kODAttributeTypeGUID, kODAttributeTypeNFSHomeDirectory, kODAttributeTypeUserShell];
        ODNode *node = local_node();
        NSArray *matches = lookup(node, kODRecordTypeUsers, kODAttributeTypeRecordName, name, attrs);
        if (matches.count != 1) return NULL;
        NSDictionary *user = details(matches[0], attrs);
        NSString *uid = [user[@"UniqueID"] firstObject];
        NSString *guid = [user[@"GeneratedUID"] firstObject];
        if (!uid || !guid ||
            lookup(node, kODRecordTypeUsers, kODAttributeTypeUniqueID, uid, attrs).count != 1 ||
            lookup(node, kODRecordTypeUsers, kODAttributeTypeGUID, guid, attrs).count != 1)
            return NULL;
        return json(user);
    }
}

char *parcela_local_identities(void) {
    @autoreleasepool {
        ODNode *node = local_node();
        NSMutableArray *rows = [NSMutableArray array];
        for (NSString *type in @[kODRecordTypeGroups, kODRecordTypeUsers]) {
            BOOL group = [type isEqualToString:kODRecordTypeGroups];
            NSMutableArray *attrs = [@[kODAttributeTypeRecordName, kODAttributeTypeGUID,
                                        kODAttributeTypePrimaryGroupID] mutableCopy];
            if (group) {
                [attrs addObjectsFromArray:@[kODAttributeTypeGroupMembers, kODAttributeTypeGroupMembership,
                                             kODAttributeTypeNestedGroups]];
            } else {
                [attrs addObject:kODAttributeTypeUniqueID];
            }
            NSArray *records = lookup(node, type, nil, nil, attrs);
            if (!records.count) return NULL;
            for (ODRecord *record in records) {
                NSArray *requested = attrs;
                BOOL service = !group && ([record.recordName isEqualToString:@"_parcela_edge"] ||
                                          [record.recordName isEqualToString:@"_parcela_issuer"]);
                if (service) {
                    requested = [attrs arrayByAddingObjectsFromArray:@[hidden, kODAttributeTypeUserShell,
                        kODAttributeTypeNFSHomeDirectory, kODAttributeTypeAuthenticationAuthority]];
                }
                NSDictionary *row = details(record, requested);
                if (!row) return NULL;
                // macOS hides AuthenticationAuthority from service accounts.
                // Require an explicit disabled-account result in that case.
                // The administrator must still see the exact authority list.
                if (service && geteuid() != 0 && !row[@"AuthenticationAuthority"]) {
                    NSError *error = nil;
                    BOOL allowed = [record authenticationAllowedAndReturnError:&error];
                    if (!allowed && [error.domain isEqualToString:ODFrameworkErrorDomain] &&
                        error.code == kODErrorCredentialsAccountDisabled) {
                        NSMutableDictionary *checked = [row mutableCopy];
                        checked[@"AccountDisabled"] = @YES;
                        row = checked;
                    }
                }
                [rows addObject:row];
            }
        }
        return json(rows);
    }
}

// A single create operation installs the complete record. Never update an
// existing account or briefly create a login before setting its restrictions.
int parcela_create_role(const char *name, const char *guid, unsigned int id_number, int group) {
    @autoreleasepool {
        if (getuid() || geteuid() || id_number < 201 || id_number > 499 ||
            (strcmp(name, "_parcela_edge") && strcmp(name, "_parcela_issuer")))
            return -1;
        NSString *number = [NSString stringWithFormat:@"%u", id_number];
        NSMutableDictionary *attrs = [@{
            kODAttributeTypePrimaryGroupID: @[number],
            kODAttributeTypeGUID: @[[NSString stringWithUTF8String:guid]],
        } mutableCopy];
        if (!group) {
            attrs[kODAttributeTypeUniqueID] = @[number];
            attrs[kODAttributeTypeNFSHomeDirectory] = @[@"/var/empty"];
            attrs[kODAttributeTypeUserShell] = @[@"/usr/bin/false"];
            attrs[kODAttributeTypeAuthenticationAuthority] = @[@";DisabledUser;"];
            attrs[hidden] = @[@"1"];
        }
        ODRecord *created = [local_node() createRecordWithRecordType:group ? kODRecordTypeGroups : kODRecordTypeUsers
                               name:[NSString stringWithUTF8String:name] attributes:attrs error:NULL];
        return created ? 0 : -1;
    }
}
