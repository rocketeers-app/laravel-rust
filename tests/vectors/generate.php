<?php

/**
 * Regenerates the shared test vectors from the PHP implementation, which is the reference: the Rust
 * crate and the PHP packages both assert against these files, so a behaviour change on either side
 * shows up as a failing test on the other. Run from the monorepo: `php packages/laravel-rust/tests/vectors/generate.php`.
 */

$packages = dirname(__DIR__, 3);

require $packages.'/api-client/src/Redactor.php';
require $packages.'/laravel/src/Ingest/Uuid.php';
require $packages.'/laravel/src/Ingest/PathMask.php';
require $packages.'/laravel/src/Ingest/Frame.php';
require $packages.'/laravel/src/Ingest/IngestKey.php';
require $packages.'/laravel/src/Support/HorizonSignature.php';
require $packages.'/laravel/src/Agent/Backoff.php';

use Rocketeers\Laravel\Agent\Backoff;
use Rocketeers\Laravel\Ingest\Frame;
use Rocketeers\Laravel\Ingest\IngestKey;
use Rocketeers\Laravel\Ingest\PathMask;
use Rocketeers\Laravel\Ingest\Uuid;
use Rocketeers\Laravel\Support\HorizonSignature;
use Rocketeers\Redactor;

function write_vectors(array $targets, string $name, array $data): void
{
    $json = json_encode($data, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_PRESERVE_ZERO_FRACTION)."\n";

    foreach ($targets as $directory) {
        if (! is_dir($directory)) {
            mkdir($directory, 0755, true);
        }

        file_put_contents($directory.'/'.$name.'.json', $json);
    }
}

$rust = __DIR__;
$laravel = $packages.'/laravel/tests/Fixtures/vectors';
$apiClient = $packages.'/api-client/tests/Fixtures/vectors';

$privateKey = "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA1x\nabcDEF==\n-----END RSA PRIVATE KEY-----";

$redactorCases = [
    ['op' => 'array', 'input' => ['current_password' => 'hunter2', 'client_secret' => 'sk_live_abc', 'refresh_token' => 'rt', 'X-Api-Key' => 'k', 'credentials' => ['key' => 'AKIA', 'secret' => 's'], 'user' => ['id' => 7, 'sudo_password' => 'root', 'name' => 'Taylor']]],
    ['op' => 'array', 'input' => ['server_id' => 4, 'region' => 'ams3', 'bucket' => 'backups', 'attempt' => 2, 'enabled' => true, 'ratio' => 0.5, 'nothing' => null]],
    ['op' => 'array', 'input' => ['code' => 'abc', 'key' => 'k', 'state' => 's', 'Session_Id' => 'x', 'cookie_jar' => 'y', 'credit_card_number' => '4111']],
    ['op' => 'request', 'input' => ['code' => 'oauth-code', 'key' => 'k', 'state' => 'st', 'page' => '2', 'Authorization' => ['Bearer x'], 'x-api-key' => ['k'], 'accept' => ['text/html']]],
    ['op' => 'array', 'extra_keys' => ['IBAN', 'bsn'], 'input' => ['iban' => 'NL91', 'Customer-IBAN' => 'x', 'customer_bsn' => '1', 'name' => 'n']],
    ['op' => 'string', 'input' => 'Authorization: Bearer abc.DEF-ghi_jkl|mno and more'],
    ['op' => 'string', 'input' => 'authorization: basic dXNlcjpwYXNz= trailing'],
    ['op' => 'string', 'input' => "MYSQL_PWD='s3cr3t' mysql -u root"],
    ['op' => 'string', 'input' => 'MYSQL_PWD="two words" mysql; MYSQL_PWD=plain mysqldump'],
    ['op' => 'string', 'input' => 'mysqldump --password="x y" --password=bare --password=\'quoted\''],
    ['op' => 'string', 'input' => 'sshpass -p hunter2 ssh root@host'],
    ['op' => 'string', 'input' => "CREATE USER 'a'@'%' identified by 'it''s secret';"],
    ['op' => 'string', 'input' => 'before '.$privateKey.' after'],
    ['op' => 'string', 'input' => 'GET https://api.example.test/callback?code=abc123&state=xyz&page=2&api_key=zz&client-secret=q#frag'],
    ['op' => 'string', 'input' => 'https://x.test/download?signature=abcdef&expires=123&X-Amz-Credential=AKIA%2F'],
    ['op' => 'string', 'input' => 'nothing to see here: ?page=2&sort=name'],
    ['op' => 'string', 'input' => '{"user":"taylor","password":"secret","nested":{"token":"t","list":[1,2]}}', 'compare' => 'json'],
    ['op' => 'string', 'input' => '[{"api_key":"k","id":1},{"id":2}]', 'compare' => 'json'],
    ['op' => 'string', 'input' => '  {not json at all'],
    ['op' => 'code', 'input' => '$client->withToken(\'x\')->header(\'Authorization: Bearer sk_live_123\');'],
    ['op' => 'code_snippet', 'input' => [10 => '$key = <<<KEY', 11 => '-----BEGIN RSA PRIVATE KEY-----', 12 => 'MIIEowIBAAKCAQEA1x', 13 => '-----END RSA PRIVATE KEY-----', 14 => 'KEY;']],
    ['op' => 'code_snippet', 'input' => [20 => '    abcDEF==', 21 => '    -----END RSA PRIVATE KEY-----\';', 22 => '    return $key;']],
    ['op' => 'code_snippet', 'input' => [30 => '    $k = \'-----BEGIN PRIVATE KEY-----', 31 => '      MIIB', 32 => '    \';']],
    ['op' => 'trace', 'input' => [
        ['file' => 'src/a.rs', 'line' => 3, 'function' => 'handler', 'application_frame' => true, 'code_snippet' => [2 => 'let token = "x";', 3 => 'post("Authorization: Bearer abc")']],
        ['file' => 'vendor/x', 'line' => 9, 'function' => 'call', 'application_frame' => false],
    ]],
    ['op' => 'payload', 'input' => [
        'environment' => 'production',
        'code' => 500,
        'exception' => 'core::io::error::Error',
        'message' => 'Request to https://hooks.test/x?token=abc failed',
        'context' => ['user.id' => 7, 'api_token' => 'secret', 'tenant' => 'acme'],
        'querystring' => ['code' => 'c', 'page' => '1'],
        'inputs' => ['email' => 'a@b.test', 'password' => 'p', 'key' => 'k'],
        'headers' => ['authorization' => ['Bearer x'], 'cookie' => ['a=b'], 'user-agent' => ['curl/8']],
        'cookies' => ['laravel_session' => 'abc', 'theme' => 'dark'],
        'sessions' => ['_token' => 't', 'cart' => [1, 2]],
        'trace' => [['file' => 'src/main.rs', 'line' => 1, 'code_snippet' => [1 => 'Authorization: Bearer abc']]],
        'body' => '{"job":"SendMail","data":{"password":"x"}}',
    ]],
];

$redactorVectors = [];

foreach ($redactorCases as $case) {
    $redactor = new Redactor($case['extra_keys'] ?? []);

    $expected = match ($case['op']) {
        'array' => $redactor->redactArray($case['input']),
        'request' => $redactor->redactRequestData($case['input']),
        'string' => $redactor->redactString($case['input']),
        'code' => $redactor->redactCode($case['input']),
        'code_snippet' => $redactor->redactCodeSnippet($case['input']),
        'trace' => $redactor->redactTrace($case['input']),
        'payload' => $redactor->redactPayload($case['input']),
    };

    $redactorVectors[] = [
        'op' => $case['op'],
        'extra_keys' => $case['extra_keys'] ?? [],
        'compare' => $case['compare'] ?? 'exact',
        'input' => $case['input'],
        'expected' => $expected,
    ];
}

write_vectors([$rust, $apiClient], 'redactor', ['redacted' => Redactor::REDACTED, 'cases' => $redactorVectors]);

$paths = ['/', '', '/users/42', '/bot123456:AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw/sendMessage', '/hooks/T0000000/B000000/XXXXXXXXXXXXXXXXXXXXXXXX', '/files/550e8400-e29b-41d4-a716-446655440000', '/v1/charges/ch_3NqLb2BvX9a8YcDf', '/short1a2b', '/onlylettersbutverylongsegmenthere', '/1234567890123456789', '/a//b/', '/download/abcdefghij123456/report.pdf'];

write_vectors([$rust, $laravel], 'path_mask', ['mask' => PathMask::MASK, 'cases' => array_map(fn (string $path): array => ['path' => $path, 'expected' => PathMask::mask($path)], $paths)]);

$uuids = ['550e8400-e29b-41d4-a716-446655440000', '550E8400-E29B-41D4-A716-446655440000', '550e8400e29b41d4a716446655440000', '550e8400-e29b-41d4-a716-44665544000', 'g50e8400-e29b-41d4-a716-446655440000', "550e8400-e29b-41d4-a716-446655440000\n", ''];

write_vectors([$rust, $laravel], 'uuid', ['cases' => array_map(fn (string $value): array => ['value' => $value, 'valid' => Uuid::isValid($value)], $uuids)]);

$tokens = ['test-token', '1|abcdefghijklmnopqrstuvwxyz0123456789', ''];

write_vectors([$rust, $laravel], 'ingest_key', ['cases' => array_map(fn (string $token): array => ['token' => $token, 'key' => IngestKey::fromToken($token)], $tokens)]);

$key = IngestKey::fromToken('test-token');
$body = "{\"t\":\"error\",\"v\":1}\n{\"t\":\"outgoing_request\",\"v\":1}";
$frame = Frame::encode($key, $body);
$header = 'v1:'.$key.':';

$parseBuffers = [
    'complete' => $frame,
    'ping' => Frame::encode($key, Frame::PING),
    'empty' => '',
    'prefix only' => substr($frame, 0, 2),
    'prefix and colon' => strstr($frame, ':', true).':',
    'partial version' => strstr($frame, ':', true).':v',
    'partial key' => strstr($frame, ':', true).':v1:'.substr($key, 0, 10),
    'missing last byte' => substr($frame, 0, -1),
    'wrong key' => Frame::encode(IngestKey::fromToken('other-token'), $body),
    'wrong version' => strlen('v2:'.$key.':x').':v2:'.$key.':x',
    'malformed version' => strlen('xx:'.$key.':x').':xx:'.$key.':x',
    'non digit prefix' => 'ab:v1:'.$key.':x',
    'zero length' => '0:',
    'too many digits' => '12345678:',
    'oversized' => (Frame::MAX_BYTES + 1).':',
    'colon free header' => '200:'.str_repeat('a', 70),
    'only version and colon complete' => '3:v1:',
    'body containing colons' => Frame::encode($key, '{"a":"b:c:d"}'),
];

write_vectors([$rust, $laravel], 'frame', [
    'token' => 'test-token',
    'key' => $key,
    'max_bytes' => Frame::MAX_BYTES,
    'encode' => [
        ['body' => $body, 'expected' => $frame],
        ['body' => Frame::PING, 'expected' => Frame::encode($key, Frame::PING)],
        ['repeat' => 'x', 'count' => Frame::MAX_BYTES - strlen($header), 'expected_length' => strlen((string) Frame::encode($key, str_repeat('x', Frame::MAX_BYTES - strlen($header))))],
        ['repeat' => 'x', 'count' => Frame::MAX_BYTES - strlen($header) + 1, 'expected' => null],
    ],
    'parse' => array_map(fn (string $name, string $buffer): array => ['name' => $name, 'buffer' => $buffer, 'expected' => Frame::parse($buffer, $key)], array_keys($parseBuffers), $parseBuffers),
]);

$secret = '01a26110-1e1c-70b8-b87b-43deae099dfc';
$future = 4102444800;
$past = 946684800;

write_vectors([$rust, $laravel], 'horizon_signature', [
    'path' => HorizonSignature::PATH,
    'purpose' => HorizonSignature::PURPOSE,
    'sign' => array_map(fn (array $case): array => [...$case, 'signature' => HorizonSignature::sign($case['expires'], $case['secret'])], [
        ['expires' => $future, 'secret' => $secret],
        ['expires' => 1765380000, 'secret' => 'another-secret'],
    ]),
    'verify' => [
        ['signature' => HorizonSignature::sign($future, $secret), 'expires' => (string) $future, 'secret' => $secret, 'valid' => HorizonSignature::verify(HorizonSignature::sign($future, $secret), (string) $future, $secret)],
        ['signature' => HorizonSignature::sign($past, $secret), 'expires' => (string) $past, 'secret' => $secret, 'valid' => HorizonSignature::verify(HorizonSignature::sign($past, $secret), (string) $past, $secret)],
        ['signature' => HorizonSignature::sign($future, $secret), 'expires' => (string) $future, 'secret' => 'wrong', 'valid' => HorizonSignature::verify(HorizonSignature::sign($future, $secret), (string) $future, 'wrong')],
        ['signature' => HorizonSignature::sign($future, $secret), 'expires' => $future.'x', 'secret' => $secret, 'valid' => HorizonSignature::verify(HorizonSignature::sign($future, $secret), $future.'x', $secret)],
        ['signature' => '', 'expires' => (string) $future, 'secret' => $secret, 'valid' => HorizonSignature::verify('', (string) $future, $secret)],
        ['signature' => HorizonSignature::sign($future, $secret), 'expires' => (string) $future, 'secret' => '', 'valid' => HorizonSignature::verify(HorizonSignature::sign($future, $secret), (string) $future, '')],
    ],
]);

$backoffCases = [];

foreach ([[1, 0.0, null], [1, 1.0, null], [1, 0.5, null], [2, 0.5, null], [3, 0.25, null], [6, 1.0, null], [7, 1.0, null], [12, 0.5, null], [0, 0.5, null], [1, 0.1, 30], [8, 0.9, 5], [3, 1.5, null], [3, -1.0, null]] as [$failures, $random, $retryAfter]) {
    $backoffCases[] = ['failures' => $failures, 'random' => $random, 'retry_after' => $retryAfter, 'delay' => (new Backoff(fn (): float => $random))->delay($failures, $retryAfter)];
}

$retryAfterHeaders = ['30', ' 12 ', '', '1.5', '-1', 'Wed, 21 Oct 2026 07:28:00 GMT', '0'];

write_vectors([$rust, $laravel], 'backoff', [
    'delay' => $backoffCases,
    'retry_after' => array_map(fn (string $header): array => ['header' => $header, 'seconds' => Backoff::retryAfter($header)], $retryAfterHeaders),
]);

require $packages.'/laravel/src/Ingest/RecordOutgoingRequests.php';

$record = Rocketeers\Laravel\Ingest\RecordOutgoingRequests::class;
$timestamp = new ReflectionMethod($record, 'timestamp');
$port = new ReflectionMethod($record, 'port');

write_vectors([$rust, $laravel], 'outgoing_record', [
    'timestamp' => array_map(fn (float $time): array => ['time' => $time, 'expected' => $timestamp->invoke(null, $time)], [1765380000.0, 1765380000.123456, 1765380000.9999, 946684800.5]),
    'port' => array_map(fn (array $case): array => [...$case, 'expected' => $port->invoke(null, $case['scheme'], $case['port'])], [
        ['scheme' => 'http', 'port' => null],
        ['scheme' => 'http', 'port' => 80],
        ['scheme' => 'https', 'port' => 443],
        ['scheme' => 'https', 'port' => 80],
        ['scheme' => 'http', 'port' => 8080],
        ['scheme' => 'https', 'port' => 8443],
    ]),
    'duration_ms' => array_map(fn (int $nanos): array => ['nanos' => $nanos, 'expected' => round(max(0, $nanos) / 1e6, 2)], [0, 1, 4999, 5000, 1234567, 12345678, 1005000, 2675000, 1000000000]),
]);

fwrite(STDOUT, "Vectors written.\n");
