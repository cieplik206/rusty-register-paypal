/*
 * PayPal's Smart Buttons for Rusty Register, without any framework.
 *
 * Mounts every element with `data-paypal-smart-button`, also ones a checkout renders later, or
 * call `RustyRegisterPaypal.mount(element, options)` yourself. Options (or data attributes):
 *
 *   payUrl        the payment page of an order checkout already placed (`data-pay-url`);
 *   placeOrderUrl the core's place order endpoint (`data-place-order-url`), called when the
 *                 shopper clicks the button; checkout's answer must lead to the payment page;
 *   placeOrder    instead of placeOrderUrl, a function returning a Promise of that answer's URL;
 *   sdkUrl        PayPal's SDK for the shop's client id and the order's currency (`data-sdk-url`);
 *   configUrl     `/paypal/smart-button/config`, to read sdkUrl for the visitor's cart;
 *   csrfToken     the page's CSRF token (`data-csrf-token`, else `<meta name="csrf-token">`).
 *
 * The amount is never sent from here: the server creates and checks the PayPal order for the
 * order the core placed, in that order's currency.
 */
(function () {
    'use strict';

    var sdkPromise = null;

    function loadSdk(url) {
        if (window.paypal && typeof window.paypal.Buttons === 'function') {
            return Promise.resolve(window.paypal);
        }

        if (!sdkPromise) {
            sdkPromise = new Promise(function (resolve, reject) {
                var script = document.createElement('script');
                script.src = url;
                script.async = true;
                script.onload = function () {
                    window.paypal ? resolve(window.paypal) : reject(new Error('PayPal SDK did not load'));
                };
                script.onerror = function () {
                    sdkPromise = null;
                    reject(new Error('PayPal SDK did not load'));
                };
                document.head.appendChild(script);
            });
        }

        return sdkPromise;
    }

    function csrf(options) {
        if (options.csrfToken) {
            return options.csrfToken;
        }

        var meta = document.querySelector('meta[name="csrf-token"]');

        return meta ? meta.getAttribute('content') : '';
    }

    function request(method, url, body, options) {
        return fetch(url, {
            method: method,
            credentials: 'same-origin',
            headers: {
                'Accept': 'application/json',
                'Content-Type': 'application/json',
                'X-Requested-With': 'XMLHttpRequest',
                'X-CSRF-TOKEN': csrf(options)
            },
            body: method === 'GET' ? undefined : JSON.stringify(body || {})
        }).then(function (response) {
            return response.json().catch(function () {
                return {};
            }).then(function (data) {
                return { ok: response.ok, status: response.status, data: data || {} };
            });
        });
    }

    /** The payment page's URL without query or trailing slash: the base of its two calls. */
    function payBase(url) {
        var link = document.createElement('a');
        link.href = url;

        return (link.origin + link.pathname).replace(/\/+$/, '');
    }

    function isPayUrl(url) {
        return /\/paypal\/smart-button\/pay\/[^/?#]+/.test(url || '');
    }

    function redirectOf(answer) {
        var data = answer && answer.data ? answer.data : {};

        return data.redirect_url || (data.data && data.data.redirect_url) || null;
    }

    function mount(element, options) {
        if (!element || element.__paypalMounted) {
            return;
        }
        element.__paypalMounted = true;

        options = options || {};
        var data = element.dataset || {};
        var settings = {
            payUrl: options.payUrl || data.payUrl || null,
            placeOrderUrl: options.placeOrderUrl || data.placeOrderUrl || null,
            placeOrder: options.placeOrder || null,
            sdkUrl: options.sdkUrl || data.sdkUrl || null,
            configUrl: options.configUrl || data.configUrl || null,
            csrfToken: options.csrfToken || data.csrfToken || null,
            messages: {
                error: data.messageError || 'Something went wrong with PayPal.',
                declined: data.messageDeclined || 'PayPal declined the payment.',
                processing: data.messageProcessing || ''
            }
        };
        var placed = false;
        var container = element.querySelector('[data-paypal-buttons]') || element;
        var status = element.querySelector('[data-paypal-status]');

        function say(message) {
            if (status) {
                status.textContent = message || '';
            }
        }

        function go(url) {
            if (url) {
                window.location.assign(url);
            }
        }

        function fail(message) {
            say(message || settings.messages.error);

            return Promise.reject(new Error(message || 'PayPal'));
        }

        /** The payment page of the order: the one given, or the one checkout answers with. */
        function payment() {
            if (settings.payUrl) {
                return Promise.resolve(payBase(settings.payUrl));
            }

            var placing = settings.placeOrder
                ? Promise.resolve(settings.placeOrder()).then(function (url) {
                    return { ok: true, data: { redirect_url: url } };
                })
                : request('POST', settings.placeOrderUrl, {}, settings);

            return placing.then(function (answer) {
                var url = redirectOf(answer);

                if (!isPayUrl(url)) {
                    // Checkout sent the shopper elsewhere (sign in, cart): follow it.
                    go(url);

                    return fail(answer.data && answer.data.message);
                }

                placed = true;
                settings.payUrl = url;

                return payBase(url);
            });
        }

        function createOrder() {
            say('');

            return payment().then(function (base) {
                return request('POST', base + '/orders', {}, settings).then(function (answer) {
                    if (answer.ok && answer.data.id) {
                        return answer.data.id;
                    }

                    if (answer.data.paid) {
                        go(answer.data.redirect_url);
                    }

                    return fail(answer.data.message);
                });
            });
        }

        function onApprove(approval, actions) {
            say(settings.messages.processing);

            return request('POST', payBase(settings.payUrl) + '/capture', { order_id: approval.orderID }, settings)
                .then(function (answer) {
                    if (answer.status === 422 && answer.data.declined) {
                        say(answer.data.message || settings.messages.declined);

                        return actions.restart();
                    }

                    if (answer.ok || answer.data.paid || answer.data.pending) {
                        return go(answer.data.redirect_url || settings.payUrl);
                    }

                    return fail(answer.data.message);
                });
        }

        function leave() {
            // The order exists once checkout placed it: its payment page lets the shopper try again.
            if (placed) {
                go(settings.payUrl);
            }
        }

        var sdk = settings.sdkUrl
            ? Promise.resolve(settings.sdkUrl)
            : request('GET', settings.configUrl, null, settings).then(function (answer) {
                if (!answer.ok || !answer.data.available || !answer.data.sdk_url) {
                    element.hidden = true;

                    return Promise.reject(new Error('PayPal is not available for this cart'));
                }

                if (answer.data.messages) {
                    settings.messages.error = answer.data.messages.error || settings.messages.error;
                    settings.messages.declined = answer.data.messages.declined || settings.messages.declined;
                }

                return answer.data.sdk_url;
            });

        sdk.then(loadSdk).then(function (paypal) {
            return paypal.Buttons({
                style: { layout: 'vertical', shape: 'rect' },
                createOrder: createOrder,
                onApprove: onApprove,
                onCancel: leave,
                onError: function () {
                    say(settings.messages.error);
                    leave();
                }
            }).render(container);
        }).catch(function (error) {
            if (!element.hidden) {
                say(settings.messages.error);
            }

            if (window.console) {
                window.console.warn('PayPal:', error && error.message);
            }
        });
    }

    function mountAll(root) {
        var elements = (root || document).querySelectorAll('[data-paypal-smart-button]');

        for (var index = 0; index < elements.length; index++) {
            mount(elements[index]);
        }
    }

    window.RustyRegisterPaypal = { mount: mount, mountAll: mountAll, payBase: payBase, isPayUrl: isPayUrl };

    function start() {
        mountAll(document);

        if (window.MutationObserver) {
            new MutationObserver(function () {
                mountAll(document);
            }).observe(document.body, { childList: true, subtree: true });
        }
    }

    if (document.readyState === 'loading') {
        document.addEventListener('DOMContentLoaded', start);
    } else {
        start();
    }
})();
